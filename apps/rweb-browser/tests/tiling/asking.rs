//! Conversations with AI services in the window, against a service on a loopback port: what opens for a
//! question, how its answer is drawn, what ends its request, and the field of the next one.

use std::pin::Pin;
use std::task::Waker;

use gpui_kit::component::input::TextareaState;
use gpui_kit::{KeyDownEvent, Keystroke, Modifiers, ScrollDelta, ScrollEvent, point};
use rweb::doc::{DocBlock, Document, InlineSpan};
use rweb_browser::ai::{AiConversation, AiError, AiExchange};
use rweb_browser::desks::MobileStageMode;
use rweb_browser::gpui::{
    AskSelection, CompareAnswers, Look, Reload, SearchSelection, ToggleShortcuts,
};
use rweb_browser::press::MEANT_AFTER;
use rweb_browser::providers::{
    ComposerInput, Endpoint, ProviderId, ProviderKind, ProviderRegistry, ProviderSpec, Secret,
    SecretLookup, vars,
};
use rweb_browser::synthesis::{ComparedBy, ConsensusState};
use rweb_browser::tab::Slot;
use rweb_browser::tabs::{Meanwhile, Place};
use rweb_browser::web::{WebProfile, WebSurfaces};
use rweb_flow::fenwick::{ScrollAlign, ScrollAnchor};
use rweb_flow::selection::{DocPos, SelectionRange};
use rweb_flow::units::Lu;
use rweb_runtime::transport::{self, FetchError, Response};
use rweb_webview::policy::WebFallbackMode;
use rweb_webview::scripted::ScriptedFactory;

use crate::service::{CHAT_END, KEY, Keys, NoKeys, Part, Service, chat};

use super::bar::{click_at, double_click_at, on_pill, tab_to};
use super::commands::{act, resize, rows};
use super::find::{marks, query};
use super::keyboard::ring;
use super::pointer::passes;
use super::talk::{NoKey, Standing, stands};

use super::{commands, menus, quitting, *};

/// [`Keys`], once the user has set them.
#[derive(Default)]
pub(super) struct Later(pub(super) Cell<bool>);

impl SecretLookup for Later {
    fn secret(&self, name: &str) -> Option<Secret> {
        Keys.secret(name).filter(|_| self.0.get())
    }
}

/// A window whose pages come from `server`, with the services of `registry` and `keys`.
pub(super) fn window_with(
    cx: &mut TestAppContext,
    server: &scripted::Server,
    registry: ProviderRegistry,
    keys: Rc<dyn SecretLookup>,
) -> Harness {
    let pages = Rc::new(server.clone());
    let with = move |w: BrowserWindow, _| w.with_services(registry, keys);
    open_made(cx, pages, RuntimeLimits::DEFAULT, |rt| rt, with)
}

/// A window whose pages come from `server`, with the services of `service` as they are over the internet, but
/// for the one on this computer ([`Service::registry_away`]).
fn window_away(cx: &mut TestAppContext, server: &scripted::Server, service: &Service) -> Harness {
    window_away_with(cx, server, service, service.registry_away())
}

/// The same with the services of `registry`, which are those of `service`.
pub(super) fn window_away_with(
    cx: &mut TestAppContext,
    server: &scripted::Server,
    service: &Service,
    registry: ProviderRegistry,
) -> Harness {
    let pages = Rc::new(server.clone());
    let net = service.network();
    let with = move |w: BrowserWindow, _| {
        let w = w.with_services(registry, Rc::new(Keys));
        w.with_ai_network(net)
    };
    open_made(cx, pages, RuntimeLimits::DEFAULT, |rt| rt, with)
}

/// The AI services of `registry`, of which the user has Claude for what they name none for.
pub(super) fn with_claude(registry: &ProviderRegistry) -> ProviderRegistry {
    let mut with = ProviderRegistry::configured(&|name| match name {
        vars::AI => Some("Claude".into()),
        _ => None,
    })
    .unwrap();
    for id in [ProviderId::Claude, ProviderId::ChatGpt, ProviderId::Local] {
        with.set(registry.get(id).unwrap().clone());
    }
    with
}

/// Asks `question` of `services`, as the user does who chose these.
pub(super) fn launch(
    h: &Harness,
    cx: &mut TestAppContext,
    question: &str,
    services: &[ProviderId],
) {
    let launch = match ComposerInput::parse(question, services) {
        Ok(ComposerInput::Launch(launch)) => launch,
        other => panic!("{other:?}"),
    };
    let launched = h.update(cx, |w, cx| w.launch(&launch, Place::Beside, cx));
    launched.expect("it opens");
    drawn(h, cx);
}

/// Opens an empty conversation with `service` beside the active square.
pub(super) fn talk(h: &Harness, cx: &mut TestAppContext, service: ProviderId) -> TabKey {
    let opened = h.update(cx, |w, cx| w.open_ai_beside(None, service, cx));
    opened.expect("it opens");
    drawn(h, cx);
    active(h, cx)
}

/// Asks `question` of the service on this computer in a square of its own: the conversation, once the
/// service said `first`, and the rest of the answer.
pub(super) async fn answered(
    h: &Harness,
    cx: &mut TestAppContext,
    service: &Service,
    question: &str,
    first: &str,
) -> (TabKey, Part) {
    let part = service.answers(200);
    launch(h, cx, question, &[ProviderId::Local]);
    let tab = active(h, cx);
    part.send(&chat(first));
    shows(
        h,
        cx,
        tab,
        first.trim_end().lines().last().unwrap_or_default(),
    )
    .await;
    (tab, part)
}

/// Types `question` into the field that has the focus, and presses enter.
pub(super) fn ask(h: &Harness, cx: &mut TestAppContext, question: &str) {
    h.types(cx, question);
    h.press(cx, "enter", 1);
}

pub(super) fn conversation(w: &BrowserWindow, tab: TabKey) -> &AiConversation {
    let tab = w.tabs().tab(tab).expect("a tab");
    tab.conversation().expect("a conversation")
}

pub(super) fn answering(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> bool {
    h.update(cx, |w, _| w.tabs().tab(tab).unwrap().answering())
}

/// All of the text in the document view of `tab`.
fn said_in(w: &BrowserWindow, tab: TabKey, cx: &App) -> String {
    let view = w.document_of(tab).expect("a view").read(cx);
    let blocks = view.flow().index().blocks.iter();
    blocks
        .map(|b| b.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn said(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> String {
    h.update(cx, |w, cx| said_in(w, tab, cx))
}

/// Waits until the document view of `tab` has `text`.
pub(super) async fn shows(h: &Harness, cx: &mut TestAppContext, tab: TabKey, text: &str) {
    let what = format!("{text} to show");
    h.until(cx, &what, |w, cx| said_in(w, tab, cx).contains(text))
        .await;
}

/// The field with the focus, of the next question: unlike the others of the browser's it has several lines.
pub(super) fn field_with_focus(h: &Harness, cx: &mut TestAppContext) -> Entity<TextareaState> {
    question_with_focus(h, cx).expect("the field of a question with the focus")
}

pub(super) fn question_with_focus(
    h: &Harness,
    cx: &mut TestAppContext,
) -> Option<Entity<TextareaState>> {
    drawn(h, cx);
    let view = h.view.clone();
    h.frame(cx, |w, cx| view.read(cx).question_with_focus(w, cx))
}

/// The label of element `id` of the square of `tab`, if it is drawn.
pub(super) fn label(
    h: &Harness,
    cx: &mut TestAppContext,
    tab: TabKey,
    id: &'static str,
) -> Option<String> {
    in_square(h, cx, tab, |s, _| {
        let found = s.try_find(id)?;
        Some(found.label().unwrap_or_default().to_owned())
    })
}

/// The user looks at what is there for a moment before they press it: a button that has a service asked
/// counts no press as soon as it is there.
pub(super) fn in_a_moment(h: &Harness, cx: &mut TestAppContext) {
    drawn(h, cx);
    cx.executor().advance_clock(MEANT_AFTER);
    drawn(h, cx);
}

/// Whether the field of the next question, which has the focus and more text than there is room for, shows the
/// caret at the end of that.
pub(super) fn sees_the_caret(h: &Harness, cx: &mut TestAppContext) -> bool {
    let (field, tab) = (field_with_focus(h, cx), active(h, cx));
    let high = in_square(h, cx, tab, |s, _| s.find("question").bounds())
        .size
        .height;
    let (text, _, caret) = in_field(h, cx, &field);
    assert_eq!(caret, text.len()..text.len());
    let at = h.frame(cx, |w, cx| {
        field.update(cx, |field, cx| {
            let at = field.bounds_for_range(caret, Bounds::default(), w, cx);
            // Without what is scrolled away.
            at.expect("it is laid out").bottom()
        })
    });
    assert!(at > high, "all of it has room: {text}");
    let scrolled = field.read_with(cx, |field, _| field.scroll_offset().y);
    (px(0.)..=high).contains(&(at + scrolled))
}

/// Clicks element `id` of the browser's in the square of `tab`, as who saw it there.
pub(super) fn click_row(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: &'static str) {
    if matches!(id, "ask-again" | "reload") {
        in_a_moment(h, cx);
    }
    in_square(h, cx, tab, |s, cx| s.click(id, cx));
    drawn(h, cx);
}

/// Paragraphs `range`, in Markdown.
fn paragraphs(range: Range<usize>) -> String {
    let line = |n| format!("This is number {n} of them, and says no more than that.\n\n");
    range.map(line).collect()
}

/// Where the reader of `tab` is.
fn place_in(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> ScrollAnchor {
    drawn(h, cx);
    let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
    view.read_with(cx, |d, _| d.flow().anchor())
}

/// Scrolls the conversation of `tab` by `by` pixels, with the wheel.
fn wheel(h: &Harness, cx: &mut TestAppContext, tab: TabKey, by: f32) {
    let delta = ScrollDelta::Pixels(point(px(0.), px(-by)));
    in_square(h, cx, tab, |s, cx| s.scroll("page", delta, cx));
    drawn(h, cx);
}

#[gpui_kit::test]
async fn a_question_to_three_opens_three_squares_and_docks_the_others(cx: &mut TestAppContext) {
    use ProviderId::{ChatGpt, Claude, Custom, Local};
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    fixture::serve(&server, "/draft", "/draft", CapabilityMask::EMPTY);
    fixture::serve_page(&server, "/tall", "/tall", CapabilityMask::EMPTY);
    go(&h, cx, "/draft");
    h.ready(cx).await;
    let pages = [active(&h, cx), beside(&h, cx, "/tall").await];

    // In which order the services are reached is not said, so each of them says the same.
    for _ in 0..3 {
        service.says(500, "{}");
    }
    let asked = [Claude, ChatGpt, Local];
    launch(&h, cx, "When is high tide?", &asked);
    let squares = h.update(cx, |w, _| w.tabs().desks().on_screen());
    assert_eq!(squares.len(), 3);
    for (tab, id) in squares.iter().zip(asked) {
        let with = h.update(cx, |w, _| conversation(w, *tab).provider());
        assert_eq!(with, id);
        stands(&h, cx, *tab, Standing::Error).await;
        assert!(said(&h, cx, *tab).starts_with("When is high tide?\n"));
        let name = id.name();
        let badge = format!("About This Page: Conversation with {name}, an AI service");
        assert_eq!(label(&h, cx, *tab, "engine-badge"), Some(badge));
    }
    let mut targets: Vec<_> = service.asked().into_iter().map(|a| a.target).collect();
    targets.sort();
    assert_eq!(
        targets,
        ["/v1/chat", "/v1/chat/completions", "/v1/messages"]
    );
    for request in service.asked() {
        assert!(request.body.to_string().contains("When is high tide?"));
    }
    // The pages are in the bar, as they were, and what is typed next is a question.
    for page in pages {
        assert!(!text(&h, cx, page, "root").is_empty());
        assert!(!squares.contains(&page));
    }
    assert!(squares.contains(&active(&h, cx)));
    let tab = active(&h, cx);
    h.types(cx, "And low tide?");
    let field = field_with_focus(&h, cx);
    assert_eq!(in_field(&h, cx, &field).0, "And low tide?");

    // A search loads its results, though its square was never drawn before, and an AI service beside it
    // is asked.
    let results = Document::new().block(DocBlock::text("The results"));
    let results = rweb::data::PageData::Document(results);
    server.answer_url(
        &format!("{}/find?q=tides", service.origin),
        scripted::Answer::frames(&scripted::data_page("/find?q=tides", &results)),
    );
    let part = service.answers(200);
    launch(&h, cx, "tides", &[Custom, Local]);
    let [search, answer] = h.update(cx, |w, _| w.tabs().desks().on_screen())[..] else {
        panic!("two squares");
    };
    shows(&h, cx, search, "The results").await;
    part.send(&chat("At noon."));
    shows(&h, cx, answer, "At noon.").await;
    assert_eq!(service.asked().len(), 4);
    assert_eq!(h.update(cx, |w, _| w.tabs().len()), 7);
    let kept = h.update(cx, |w, _| conversation(w, tab).standing());
    assert_eq!(kept, Standing::Error);
}

#[gpui_kit::test]
async fn the_results_of_a_search_show_in_their_web_view(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let factory = ScriptedFactory::new();
    let (maker, registry) = (factory.clone(), service.registry());
    let with = move |w: BrowserWindow, embedder| {
        let mode = WebFallbackMode::UnrestrictedPublic;
        let profile = WebProfile::new::<&str>(mode, [], CookieJar::default()).unwrap();
        let web = WebSurfaces::new(Rc::new(profile), embedder).with_backend(maker);
        w.with_web(web).with_services(registry, Rc::new(NoKeys))
    };
    let pages = Rc::new(server.clone());
    let h = open_made(cx, pages, RuntimeLimits::DEFAULT, |rt| rt, with);
    drawn(&h, cx);
    // In a blank tab that comes back from the bar for it, and beside that, once it flew there.
    let blank = active(&h, cx);
    empty_stage(&h, cx, blank);
    for squares in 1..3 {
        server.answer_url(
            &format!("{}/find?q=tides", service.origin),
            scripted::Answer::full(200, "text/html", b"<p>the results</p>"),
        );
        launch(&h, cx, "tides", &[ProviderId::Custom]);
        h.until(cx, "the web view", |w, _| {
            matches!(w.active().slot(), Slot::Web(_))
        })
        .await;
        let surface = factory.last().unwrap();
        surface.run_pending();
        cx.run_until_parked();
        rest(&h, cx);
        assert!(surface.is_visible());
        let on_screen = h.update(cx, |w, _| w.tabs().desks().on_screen());
        assert_eq!((on_screen[0], on_screen.len()), (blank, squares));
    }
}

#[gpui_kit::test]
async fn what_cannot_be_asked_opens_nothing(cx: &mut TestAppContext) {
    // There is no search of the user's own in it.
    let server = scripted::Server::default();
    let h = window_with(cx, &server, ProviderRegistry::default(), Rc::new(NoKeys));
    fixture::serve(&server, "/draft", "/draft", CapabilityMask::EMPTY);
    go(&h, cx, "/draft");
    h.ready(cx).await;
    let services = [ProviderId::Local, ProviderId::Custom];
    let launch = match ComposerInput::parse("tides", &services) {
        Ok(ComposerInput::Launch(launch)) => launch,
        other => panic!("{other:?}"),
    };
    let refused = h.update(cx, |w, cx| {
        let launched = w.launch(&launch, Place::Beside, cx);
        [launched, w.open_ai_beside(None, ProviderId::Custom, cx)]
    });
    let why = "there is no search of your own: set RWEB_SEARCH_URL";
    assert_eq!(refused, [Err(why.to_owned()), Err(why.to_owned())]);
    drawn(&h, cx);
    assert_eq!(h.update(cx, |w, _| w.tabs().len()), 1);
    assert!(!h.update(cx, |w, _| w.has_asked()));
}

#[gpui_kit::test]
async fn without_a_key_the_square_says_which_one_is_missing(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let keys = Rc::new(Later::default());
    let h = window_with(cx, &server, service.registry(), keys.clone());
    let part = service.answers(200);
    launch(&h, cx, "When?", &[ProviderId::ChatGpt, ProviderId::Local]);
    let [cloud, local] = h.update(cx, |w, _| w.tabs().desks().on_screen())[..] else {
        panic!("two squares");
    };
    // The other one goes on.
    part.send(&chat("At noon."));
    shows(&h, cx, local, "At noon.").await;
    let missing = Standing::NoKey(NoKey::NotSet("OPENAI_API_KEY"));
    stands(&h, cx, cloud, missing).await;
    assert_eq!(said(&h, cx, cloud), "When?\nChatGPT");
    assert_eq!(service.asked().len(), 1);
    // Nothing can be stopped there, and nowhere is it offered to ask again: what is missing comes only with
    // another start of the browser.
    let offers = |h: &Harness, cx: &mut TestAppContext, tab| {
        let ids = ["reload", "ask-again", "stop", "stop-answer"];
        ids.map(|id| label(h, cx, tab, id).is_some())
    };
    assert_eq!(offers(&h, cx, cloud), [false; 4]);
    assert_eq!(offers(&h, cx, local), [false, false, true, true]);
    stage(&h, cx, StageMove::Focus(cloud));
    assert!(!offered_now(&h, cx, "Reload"));
    h.press(cx, "secondary-r", 1);
    stands(&h, cx, cloud, missing).await;
    assert_eq!(service.asked().len(), 1);
    // Another question waits with it, and is in the conversation and not in the field any more.
    ask(&h, cx, "Where?");
    let waits = "When?\nChatGPT, no answer\n\nWhere?\nChatGPT, with 1 square";
    assert_eq!(said(&h, cx, cloud), waits);
    stands(&h, cx, cloud, missing).await;
    let field = field_with_focus(&h, cx);
    assert_eq!(in_field(&h, cx, &field).0, "");
    // Once there is a key both are asked with the next one.
    keys.0.set(true);
    let first = service.answers(200);
    ask(&h, cx, "How?");
    first.send(&chat("In"));
    shows(&h, cx, cloud, "In").await;
    assert_eq!(offers(&h, cx, cloud), [false, false, true, true]);
    let body = service.asked()[1].body.to_string();
    assert!(body.contains("When?") && body.contains("Where?"), "{body}");
    assert!(service.asked()[1].holds_the_key());
}

#[gpui_kit::test]
async fn an_answer_is_drawn_as_it_comes_and_the_reader_s_place_holds(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let start = ScrollAnchor::default();
    let (tab, part) = answered(&h, cx, &service, "How many?", &paragraphs(0..2)).await;
    assert!(!said(&h, cx, tab).contains("number 2 "));
    assert!(answering(&h, cx, tab));
    // An image is a link, and nothing loads it.
    let image = format!("![a map]({}/map.png)\n\n", service.origin);
    part.send(&chat(&format!("{image}{}", paragraphs(2..200))));
    shows(&h, cx, tab, "number 199 ").await;
    assert!(said(&h, cx, tab).contains("a map"));
    assert_eq!(service.asked().len(), 1);
    assert_eq!(place_in(&h, cx, tab), start, "the reader is at its start");
    part.send(CHAT_END);
    h.until(cx, "its end", |w, _| !w.active().answering()).await;

    // The next question goes as far up as there is something below it, and then to the top.
    let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
    let in_view = |cx: &mut TestAppContext, block: usize| {
        drawn(&h, cx);
        view.read_with(cx, |d, _| d.flow().visible_blocks().contains(&block))
    };
    let blocks = |cx: &mut TestAppContext| view.read_with(cx, |d, _| d.flow().block_count());
    let part = service.answers(200);
    let asked = blocks(cx);
    ask(&h, cx, "And then?");
    // Its rule, its words and who answers it.
    assert_eq!(blocks(cx), asked + 3);
    assert!(in_view(cx, asked) && place_in(&h, cx, tab).block < asked);
    let field = field_with_focus(&h, cx);
    assert_eq!(in_field(&h, cx, &field).0, "", "it was sent");
    let rule = ScrollAnchor {
        block: asked,
        offset: Lu::ZERO,
    };
    part.send(&chat(&paragraphs(200..203)));
    shows(&h, cx, tab, "number 202 ").await;
    assert!(in_view(cx, asked) && in_view(cx, asked + 3));
    part.send(&chat(&paragraphs(203..260)));
    shows(&h, cx, tab, "number 259 ").await;
    assert_eq!(place_in(&h, cx, tab), rule);
    part.send(&chat(&paragraphs(260..300)));
    shows(&h, cx, tab, "number 299 ").await;
    assert_eq!(place_in(&h, cx, tab), rule);

    // Wherever the reader goes, they stay: with find open, whose match is elsewhere, at the very end,
    // and in the last paragraph while it grows. So does what they selected.
    h.update(cx, |w, cx| w.find_text("number 20 ", cx));
    view.update(cx, |d, cx| {
        let match_at = d.flow().current_match().expect("it is found").block;
        d.flow_mut().begin_selection(
            rweb_flow::selection::DocPos::new(match_at, 3),
            rweb_flow::selection::Granularity::Paragraph,
        );
        cx.notify();
    });
    let selected = view.read_with(cx, |d, _| d.selected_text());
    assert!(selected.contains("number 20 "), "{selected}");
    let to_the_end = |cx: &mut TestAppContext| {
        view.update(cx, |d, cx| {
            let max = d.flow().virtualizer().max_scroll();
            d.flow_mut().scroll_to(max);
            cx.notify();
        });
        drawn(&h, cx);
    };
    for (n, by) in [(300, 700.), (330, -300.), (360, 0.)] {
        match by {
            0. => to_the_end(cx),
            by => wheel(&h, cx, tab, by),
        }
        let reads = place_in(&h, cx, tab);
        for part_of in [n..n + 1, n + 1..n + 30] {
            // The last one is not over.
            let last = part_of.end - 1;
            part.send(&chat(paragraphs(part_of).trim_end()));
            shows(&h, cx, tab, &format!("number {last} ")).await;
            assert_eq!(place_in(&h, cx, tab), reads, "{by}");
            part.send(&chat(
                " And on it goes, for more than a line of it: on and on it goes.\n\n",
            ));
            h.until(cx, "the rest of it", |w, cx| {
                said_in(w, tab, cx).ends_with("on it goes.")
            })
            .await;
            assert_eq!(place_in(&h, cx, tab), reads, "{by}");
        }
        assert_eq!(view.read_with(cx, |d, _| d.selected_text()), selected);
    }
    part.send(CHAT_END);
    h.until(cx, "its end", |w, _| !w.active().answering()).await;

    // Who scrolls before the question is at the top stays there.
    let part = service.answers(200);
    ask(&h, cx, "Is that all?");
    wheel(&h, cx, tab, -200.);
    let reads = place_in(&h, cx, tab);
    part.send(&chat(&paragraphs(400..440)));
    shows(&h, cx, tab, "number 439 ").await;
    assert_eq!(place_in(&h, cx, tab), reads);
}

#[gpui_kit::test]
async fn what_grows_below_moves_no_reader_at_the_end(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let (tab, part) = answered(&h, cx, &service, "How many?", &paragraphs(0..60)).await;
    let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
    // How high these are is known only once they are laid out.
    let words = "wide words of an answer that wrap somewhere ";
    let row = format!("| {words} | {} |\n", words.repeat(3));
    let grows = [
        format!("\n\n# {}", words.repeat(8)),
        format!("\n\n{}", words.repeat(12)),
        format!("\n\n| a | b |\n|---|---|\n{}", row.repeat(6)),
        format!("\n\n- {}\n- {}", words.repeat(6), words.repeat(4)),
    ];
    let mut all = paragraphs(0..60);
    for text in grows {
        let mut left = text.as_str();
        while !left.is_empty() {
            let (next, rest) = left.split_at(left.len().min(31));
            view.update(cx, |d, cx| {
                let end = d.flow().virtualizer().max_scroll();
                d.flow_mut().scroll_to(end);
                cx.notify();
            });
            let reads = place_in(&h, cx, tab);
            part.send(&chat(next));
            all.push_str(next);
            h.until(cx, "what comes next", |w, _| {
                let exchange = conversation(w, tab).exchange();
                matches!(exchange, AiExchange::Streaming { partial, .. } if *partial == all)
            })
            .await;
            assert_eq!(place_in(&h, cx, tab), reads, "{next}");
            left = rest;
        }
    }
}

#[gpui_kit::test]
async fn a_conversation_is_drawn_anew_only_when_it_moved(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let (tab, part) = answered(&h, cx, &service, "When?", "At noon").await;
    let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
    view.update(cx, |d, cx| {
        d.set_document(Document::new().block(DocBlock::text("Something else")), cx);
    });
    drawn(&h, cx);
    assert_eq!(said(&h, cx, tab), "Something else");
    part.send(&chat(", and at midnight."));
    shows(&h, cx, tab, "At noon, and at midnight.").await;

    // What the user selects meanwhile goes on, and what came shows when the button is let go.
    let at = in_square(&h, cx, tab, |s, _| s.find("page").bounds()).origin;
    let text = view.read_with(cx, |d, _| {
        let flow = d.flow();
        let left = f32::from(px(flow.column_x().floor_px() as f32));
        let top = flow.virtualizer().block_top(2).floor_px() as f32;
        at + point(px(left + 1.), px(top + 12.))
    });
    mouse(&h, cx, text, MouseButton::Left, true);
    let drag = |h: &Harness, cx: &mut TestAppContext, by: f32| {
        h.frame(cx, |w, cx| {
            let event = MouseMoveEvent {
                position: text + point(px(by), px(0.)),
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            };
            w.dispatch_event(event.to_platform_input(), cx);
        });
        drawn(h, cx);
        view.read_with(cx, |d, _| d.selected_text())
    };
    let some = drag(&h, cx, 30.);
    assert!(
        !some.is_empty() && "At noon, and".starts_with(&some),
        "{some}"
    );
    part.send(&chat(" So it is.\n\nThat is all."));
    h.until(cx, "it to be held", |w, _| {
        let exchange = conversation(w, tab).exchange();
        matches!(exchange, AiExchange::Streaming { partial, .. } if partial.ends_with("all."))
    })
    .await;
    drawn(&h, cx);
    let more = drag(&h, cx, 60.);
    assert!(more.len() > some.len() && more.starts_with(&some), "{more}");
    mouse(&h, cx, text, MouseButton::Left, false);
    drawn(&h, cx);
    assert!(said(&h, cx, tab).ends_with("That is all."));

    // One that is let go while the square is away is over when that is back.
    mouse(&h, cx, text, MouseButton::Left, true);
    assert!(!drag(&h, cx, 30.).is_empty());
    stage(&h, cx, StageMove::AddDesk);
    mouse(&h, cx, text, MouseButton::Left, false);
    stage(&h, cx, StageMove::SwitchDesk(0));
    part.send(&chat(" Or not."));
    shows(&h, cx, tab, "That is all. Or not.").await;
}

#[gpui_kit::test]
async fn closing_a_square_ends_its_request(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let keys = Rc::new(Later::default());
    let h = window_with(cx, &server, service.registry(), keys.clone());
    let ways = [
        "close",
        "another question",
        "another question without a key",
        "stop",
        "stop-answer",
        "secondary-.",
        "an answer too long to keep",
        "an address",
        "the window",
    ];
    let mut h = Some(h);
    for way in ways {
        let w = h.as_ref().expect("the window is open");
        keys.0.set(true);
        let part = service.answers(200);
        launch(w, cx, "When?", &[ProviderId::ChatGpt]);
        let tab = active(w, cx);
        part.send(&chat("At noon"));
        shows(w, cx, tab, "At noon").await;
        // The service says nothing more, so nothing but this ends it.
        match way {
            "close" => stage(w, cx, StageMove::Close(tab)),
            "another question" => {
                let next = service.answers(200);
                ask(w, cx, "Where?");
                part.0.closed().await;
                next.send(&chat("At the pier"));
                shows(w, cx, tab, "At the pier").await;
                let stopped = "When?\nChatGPT, stopped by you\nAt noon\n\nWhere?";
                assert!(said(w, cx, tab).starts_with(stopped));
            }
            "another question without a key" => {
                keys.0.set(false);
                ask(w, cx, "Where?");
                let missing = NoKey::NotSet("OPENAI_API_KEY");
                stands(w, cx, tab, Standing::NoKey(missing)).await;
            }
            "secondary-." => w.press(cx, way, 1),
            "an answer too long to keep" => {
                for _ in 0..5 {
                    part.send(&chat(&paragraphs(0..1000)));
                }
            }
            "an address" => {
                fixture::serve(&server, "/draft", "/draft", CapabilityMask::EMPTY);
                go(w, cx, "/draft");
            }
            "the window" => {
                let Harness { window, view, .. } = h.take().expect("the window is open");
                let closed = cx.update_window(window, |_, w, cx| {
                    // What waits for the next frame holds the view, and the platform of the tests
                    // the window that was in front.
                    w.simulate_next_frame(cx);
                    w.remove_window();
                });
                closed.expect("the window is open");
                drop(view);
                // What nothing holds any more goes at the end of the next update.
                cx.update(|_| ());
            }
            button => click_row(w, cx, tab, button),
        }
        part.0.closed().await;
        let Some(w) = &h else { continue };
        if way.contains("stop") || way == "secondary-." {
            assert!(!answering(w, cx, tab));
            assert_eq!(said(w, cx, tab), "When?\nChatGPT\nAt noon");
            stands(w, cx, tab, Standing::Stopped).await;
            assert_eq!(label(w, cx, tab, "stop"), None);
            assert!(label(w, cx, tab, "ask-again").is_some(), "it is not whole");
        }
        if way == "an address" {
            w.ready(cx).await;
        }
    }
}

#[gpui_kit::test]
async fn an_answer_goes_on_on_another_desk(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let (tab, part) = answered(&h, cx, &service, "When?", "At noon").await;
    let mut text = "At noon".to_owned();
    let pull = StageMove::PullToStage {
        tab,
        drop: None,
        ratio: None,
    };
    let lock = StageMove::ToggleLock(tab);
    // The only tab of a desk does not go to the bar.
    stage(&h, cx, StageMove::Open { beside: None });
    stage(&h, cx, StageMove::Solo(tab));
    for (away, back) in [
        (StageMove::AddDesk, StageMove::SwitchDesk(0)),
        (StageMove::DockToBar(tab), pull),
        (lock.clone(), lock),
    ] {
        stage(&h, cx, away.clone());
        part.send(&chat(", and on"));
        text.push_str(", and on");
        h.until(cx, "what comes meanwhile", |w, _| {
            let exchange = conversation(w, tab).exchange();
            matches!(exchange, AiExchange::Streaming { partial, .. } if *partial == text)
        })
        .await;
        // The bar says so while it is not on screen.
        let (meanwhile, shows) = h.update(cx, |w, _| {
            let tabs = w.tabs();
            (tabs.meanwhile(tab), tabs.desks().is_on_screen(tab))
        });
        assert_eq!(
            meanwhile,
            (!shows).then_some(Meanwhile::Answers),
            "{away:?}"
        );
        stage(&h, cx, back);
        assert!(said(&h, cx, tab).ends_with(&text), "{away:?}");
        assert_eq!(active(&h, cx), tab);
    }
    // It ends in the bar, which says so until it was on screen, on any desk.
    let bar = |h: &Harness, cx: &mut TestAppContext| {
        let says = on_pill(h, cx, tab, "pill-dot");
        (h.update(cx, |w, _| w.tabs().meanwhile(tab)), says)
    };
    stage(&h, cx, StageMove::DockToBar(tab));
    let answers = (Some(Meanwhile::Answers), Some("Answering".to_owned()));
    assert_eq!(bar(&h, cx), answers);
    part.send(CHAT_END);
    h.until(cx, "its end", |w, _| {
        !w.tabs().tab(tab).unwrap().answering()
    })
    .await;
    assert_eq!(service.asked().len(), 1);
    let says = "Answered since you saw it".to_owned();
    assert_eq!(bar(&h, cx), (Some(Meanwhile::Answered), Some(says)));
    for go in [StageMove::Solo(tab), StageMove::DockToBar(tab)] {
        stage(&h, cx, go);
        assert_eq!(bar(&h, cx), (None, None));
    }
}

#[gpui_kit::test]
async fn a_service_that_is_offline_says_so_and_is_asked_again(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    // Nobody is there where the one on this computer is to be.
    let nowhere = Service::start().origin;
    let kind = ProviderKind::LocalAi {
        endpoint: Endpoint::parse(&format!("{nowhere}/v1/chat/completions")).unwrap(),
        model: "a-model".into(),
    };
    let mut registry = service.registry();
    registry.set(ProviderSpec::new(ProviderId::Local, kind).unwrap());
    let h = window_with(cx, &server, registry, Rc::new(Keys));
    launch(&h, cx, "When?", &[ProviderId::Local]);
    let tab = active(&h, cx);
    for again in ["ask-again", "reload", "secondary-r"] {
        stands(&h, cx, tab, Standing::NobodyThere).await;
        assert!(!answering(&h, cx, tab));
        let failed = |w: &BrowserWindow| match conversation(w, tab).exchange() {
            AiExchange::Failed {
                generation,
                error: AiError::Network(_),
                ..
            } => *generation,
            other => panic!("{other:?}"),
        };
        let first = h.update(cx, |w, _| failed(w));
        // Nothing asks again by itself.
        cx.executor().advance_clock(Duration::from_secs(600));
        cx.run_until_parked();
        assert_eq!(h.update(cx, |w, _| failed(w)), first);
        match again {
            "secondary-r" => h.press(cx, again, 1),
            button => click_row(&h, cx, tab, button),
        }
        h.until(cx, "it to be asked again", |w, _| {
            matches!(conversation(w, tab).exchange(), AiExchange::Failed { generation, .. }
                if *generation > first)
        })
        .await;
    }

    // One that was only out of order answers the next time, and then there is nothing to ask again.
    service.says(503, "{}");
    launch(&h, cx, "When?", &[ProviderId::ChatGpt]);
    let tab = active(&h, cx);
    stands(&h, cx, tab, Standing::Busy).await;
    service.says(200, &format!("{}{CHAT_END}", chat("At noon.")));
    click_row(&h, cx, tab, "ask-again");
    h.until(cx, "its answer", |w, _| !w.active().answering())
        .await;
    drawn(&h, cx);
    assert_eq!(said(&h, cx, tab), "When?\nChatGPT\nAt noon.");
    assert_eq!(label(&h, cx, tab, "answer-stands"), None);
    for id in ["reload", "ask-again", "stop", "stop-answer"] {
        assert_eq!(label(&h, cx, tab, id), None, "{id}");
    }
    h.press(cx, "secondary-r", 1);
    assert_eq!(service.asked().len(), 2);
    assert_eq!(label(&h, cx, tab, "question-refused"), None);
}

#[gpui_kit::test]
async fn a_reload_leaves_an_answer_that_was_cut_at_its_longest(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let (tab, part) = answered(&h, cx, &service, "All of it?", &paragraphs(0..3)).await;
    let offered = |h: &Harness, cx: &mut TestAppContext| offered_now(h, cx, "Reload");
    let at_its_longest =
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n";
    part.send(at_its_longest);
    stands(&h, cx, tab, Standing::AtItsLongest).await;
    // By the key, by its row in the sheet of shortcuts, by an item of the application's menus and by
    // whoever has the window do it. The header has nothing that stands for it.
    let there = said(&h, cx, tab);
    assert!(there.contains("number 2 "));
    assert!(!offered(&h, cx));
    assert_eq!(label(&h, cx, tab, "reload"), None);
    h.press(cx, "secondary-r", 1);
    h.press(cx, "secondary-?", 1);
    h.frame(cx, |w, cx| {
        w.within("shortcuts").click("command-reload", cx)
    });
    h.press(cx, "escape", 1);
    act(&h, cx, Box::new(Reload));
    h.update(cx, |w, cx| w.reload(cx));
    drawn(&h, cx);
    assert_eq!(service.asked().len(), 1);
    assert_eq!(said(&h, cx, tab), there);
    // The button beside the words that say so asks again.
    let part = service.answers(200);
    click_row(&h, cx, tab, "ask-again");
    part.send(&chat("In short"));
    shows(&h, cx, tab, "In short").await;
    assert!(!said(&h, cx, tab).contains("number"));
    // One that the user stopped is asked for again by the key and by the header.
    for button in [false, true] {
        h.press(cx, "secondary-.", 1);
        stands(&h, cx, tab, Standing::Stopped).await;
        assert!(offered(&h, cx));
        let part = service.answers(200);
        match button {
            true => click_row(&h, cx, tab, "reload"),
            false => h.press(cx, "secondary-r", 1),
        }
        let says = ["Shorter", "As short as can be"][usize::from(button)];
        part.send(&chat(says));
        shows(&h, cx, tab, says).await;
    }
    assert_eq!(service.asked().len(), 4);
}

#[gpui_kit::test]
async fn no_key_is_in_what_the_window_holds(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    let holds = |h: &Harness, cx: &mut TestAppContext, tab| {
        let mut held = h.update(cx, |w, cx| {
            let talk = conversation(w, tab);
            format!("{:?} {talk:?} {}", w.tabs(), said_in(w, tab, cx))
        });
        h.frame(cx, |w, _| {
            for element in w.within("browser").elements() {
                held.push_str(element.label().unwrap_or_default());
            }
        });
        held
    };
    h.toggle_devtools(cx);
    // One that writes the key in its answer, and one that says which key it did not take.
    let part = service.answers(200);
    launch(&h, cx, "When?", &[ProviderId::ChatGpt]);
    let tab = active(&h, cx);
    part.send(&chat(&format!("With {KEY} at noon")));
    shows(&h, cx, tab, "at noon").await;
    let held = holds(&h, cx, tab);
    assert!(held.contains("With … at noon") && !held.contains(KEY));
    part.send(CHAT_END);
    h.until(cx, "its end", |w, _| !w.active().answering()).await;
    for (status, says) in [
        (401, "the service did not take the key in OPENAI_API_KEY"),
        (400, "the service answered 400: the key … is no key"),
    ] {
        let message = format!("the key {KEY} is no key");
        let error = serde_json::json!({ "error": { "message": message } });
        service.says(status, &error.to_string());
        ask(&h, cx, "Where?");
        h.until(cx, "its end", |w, _| !w.active().answering()).await;
        let held = holds(&h, cx, tab);
        assert!(held.contains(says) && !held.contains(KEY));
    }
    assert!(service.asked().iter().all(|asked| asked.holds_the_key()));
    assert_eq!(service.asked().len(), 3);
}

#[gpui_kit::test]
async fn a_half_typed_question_is_kept(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    fixture::serve(&server, "/tall", "/tall", CapabilityMask::EMPTY);
    go(&h, cx, "/tall");
    h.ready(cx).await;
    let page = active(&h, cx);
    let tab = talk(&h, cx, ProviderId::Local);
    // It has the focus as soon as it is there.
    h.types(cx, "Is it tide");
    let field = field_with_focus(&h, cx);
    h.press(cx, "left", 4);
    let compose = |h: &Harness, cx: &mut TestAppContext, text: &str| {
        h.frame(cx, |w, cx| {
            TestInput::new(handler(&field), w).compose_text(None, text, None, cx);
        });
    };
    compose(&h, cx, "high ");
    let composing = ("Is it high tide".to_owned(), Some(6..11), 11..11);
    assert_eq!(in_field(&h, cx, &field), composing);
    let swap = StageMove::PullToStage {
        tab,
        drop: Some((page, DropAction::Swap)),
        ratio: None,
    };
    let split = StageMove::Resize {
        path: Vec::new(),
        ratio: 0.3,
    };
    for mv in [swap, split] {
        stage(&h, cx, mv);
        assert_eq!(field_with_focus(&h, cx), field);
        assert_eq!(in_field(&h, cx, &field), composing);
    }
    // In the bar, behind another desk and beside another square that has the focus.
    let mut text = "Is it high tide".to_owned();
    let mut caret = 11;
    for (n, way) in ["bar", "desk", "square"].into_iter().enumerate() {
        match way {
            "bar" => dock_and_pull(&h, cx, tab, page),
            "desk" => {
                stage(&h, cx, StageMove::AddDesk);
                assert_ne!(active(&h, cx), tab);
                h.press(cx, "secondary-l", 1);
                stage(&h, cx, StageMove::SwitchDesk(0));
            }
            _ => {
                click(&h, cx, page, "first");
                assert_eq!(active(&h, cx), page);
                assert!(focused(&h, cx, page, "first"));
                stage(&h, cx, StageMove::Focus(tab));
            }
        }
        assert_eq!(field_with_focus(&h, cx), field, "{way}");
        let stands = (text.clone(), None, caret..caret);
        assert_eq!(in_field(&h, cx, &field), stands, "{way}");
        // What is typed next comes behind the caret.
        h.types(cx, &n.to_string());
        text.insert_str(caret, &n.to_string());
        caret += 1;
    }
    // The enter that says that what is composed is as it is to be asks nothing yet.
    compose(&h, cx, "x");
    text.insert(caret, 'x');
    h.press(cx, "enter", 1);
    let stands = (text.clone(), None, caret + 1..caret + 1);
    assert_eq!(in_field(&h, cx, &field), stands);
    assert!(h.update(cx, |w, _| conversation(w, tab).turns().is_empty()));
    let part = service.answers(200);
    h.press(cx, "enter", 1);
    part.send(&chat("Yes."));
    shows(&h, cx, tab, "Yes.").await;
    assert!(said(&h, cx, tab).starts_with(&text));
    assert_eq!(in_field(&h, cx, &field).0, "");
}

#[gpui_kit::test]
async fn what_is_typed_in_the_field_can_be_read_in_both_looks(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = window_with(cx, &server, ProviderRegistry::default(), Rc::new(NoKeys));
    let tab = talk(&h, cx, ProviderId::Local);
    let field = field_with_focus(&h, cx);
    // The line below what is composed is as dark as the text.
    h.frame(cx, |w, cx| {
        TestInput::new(handler(&field), w).compose_text(None, "tide", None, cx);
    });
    for look in [Look::Dark, Look::Light] {
        h.update(cx, |w, cx| w.set_look(look, cx));
        drawn(&h, cx);
        h.frame(cx, |w, _| {
            let field = w.within(("square", tab)).find("question").bounds();
            let field = field.scale(w.scale_factor());
            let mut lines = w.painted_underlines();
            lines.retain(|line| field.contains(&line.bounds.origin));
            assert_eq!(lines.len(), 1);
            assert!(lines[0].color.l < 0.2, "{look:?}: {:?}", lines[0].color);
        });
    }
}

#[gpui_kit::test]
async fn the_field_of_a_question_keeps_its_keys(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    fixture::serve(&server, "/draft", "/draft", CapabilityMask::EMPTY);
    go(&h, cx, "/draft");
    h.ready(cx).await;
    let page = active(&h, cx);
    let (tab, _part) = answered(&h, cx, &service, "How many?", &paragraphs(0..200)).await;
    wheel(&h, cx, tab, 900.);
    let reads = place_in(&h, cx, tab);
    assert!(reads.block > 0);
    let field = field_with_focus(&h, cx);
    let keys = [
        "space", "down", "up", "pagedown", "pageup", "end", "home", "a",
    ];
    for key in keys {
        h.press(cx, key, 1);
        assert_eq!(place_in(&h, cx, tab), reads, "{key}");
    }
    assert_eq!(in_field(&h, cx, &field).0.trim(), "a");
    // A press on the browser's row beside it takes nothing from it.
    let goes = in_square(&h, cx, tab, |s, _| s.find("question-goes").bounds());
    press_at(&h, cx, goes.center());
    assert_eq!(field_with_focus(&h, cx), field);
    // Escape goes back to the page, which has the keys then, and Tab to the field.
    h.press(cx, "escape", 1);
    h.press(cx, "pagedown", 1);
    let on = place_in(&h, cx, tab);
    assert!(on.block > reads.block);
    h.types(cx, "b");
    assert_eq!(in_field(&h, cx, &field).0.trim(), "a");
    h.press(cx, "tab", 1);
    assert_eq!(field_with_focus(&h, cx), field);
    assert_eq!(place_in(&h, cx, tab), on);
    // Whichever of the two had the focus last has it again.
    let there_and_back = |cx: &mut TestAppContext| {
        stage(&h, cx, StageMove::Focus(page));
        stage(&h, cx, StageMove::Focus(tab));
    };
    there_and_back(cx);
    assert_eq!(field_with_focus(&h, cx), field);
    h.press(cx, "escape", 1);
    there_and_back(cx);
    h.press(cx, "pageup", 1);
    assert_ne!(place_in(&h, cx, tab), on);
    // A press on the field goes to it, also while an address is typed, which that ends.
    h.press(cx, "secondary-l", 1);
    assert_eq!(question_with_focus(&h, cx), None);
    click_row(&h, cx, tab, "question");
    assert_eq!(field_with_focus(&h, cx), field);
    assert!(!h.update(cx, |w, _| w.active().typing().is_text()));

    // Tab goes on into what was said from the square before, which it makes the active one, then to the
    // field, and back.
    click(&h, cx, page, "draft");
    assert_eq!(active(&h, cx), page);
    let mut presses = 0;
    while active(&h, cx) == page {
        h.press(cx, "tab", 1);
        presses += 1;
        assert!(presses < 6, "it never left the page");
    }
    assert_eq!(active(&h, cx), tab);
    assert_eq!(ring(&h, cx), "document");
    h.press(cx, "tab", 1);
    assert_eq!(field_with_focus(&h, cx), field);
    h.press(cx, "shift-tab", 1);
    assert_eq!(ring(&h, cx), "document");
    h.press(cx, "shift-tab", 1);
    assert_eq!(active(&h, cx), page);
}

#[gpui_kit::test]
async fn a_key_goes_from_a_conversation_to_its_field_and_round_the_window(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let (tab, _part) = answered(&h, cx, &service, "How many?", &paragraphs(0..200)).await;
    let pill = format!("pill-{tab}");
    assert_eq!(ring(&h, cx), "question");
    let go = |cx: &mut TestAppContext, key: &str| {
        h.press(cx, key, 1);
        ring(&h, cx)
    };
    let there: Vec<String> = (0..5).map(|_| go(cx, "f6")).collect();
    assert_eq!(there, ["document", "url", &pill, "question", "document"]);
    let back: Vec<String> = (0..5).map(|_| go(cx, "shift-f6")).collect();
    assert_eq!(back, ["question", &pill, "url", "document", "question"]);
    // Escape in it goes to what was said.
    assert_eq!(go(cx, "escape"), "document");
    assert_eq!(go(cx, "escape"), "document");
    // Nothing of that asked or changed anything.
    assert_eq!(service.asked().len(), 1);
}

#[gpui_kit::test]
async fn a_conversation_is_not_closed_with_the_browser_unasked(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let page = document(&h, cx, &server, "/a", &["Above."]).await;
    // One that nothing was asked in is not missed.
    let tab = talk(&h, cx, ProviderId::Local);
    assert!(quitting::close(&h, cx));
    assert_eq!(quitting::asked(&h, cx), None);
    asks(&h, cx, &service, tab, "When?", "At noon.").await;
    assert!(!quitting::close(&h, cx));
    let says = Some("Quit and close 2 tabs?".to_owned());
    assert_eq!(quitting::asked(&h, cx), says);
    h.press(cx, "escape", 1);
    // Alone it is one tab, which nobody is asked about.
    stage(&h, cx, StageMove::Close(page));
    assert!(quitting::close(&h, cx));
}

#[gpui_kit::test]
async fn the_menu_of_a_conversation_asks_again_and_loads_nothing(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let tab = talk(&h, cx, ProviderId::Local);
    // Whether its menu has the row, which opens it.
    let can = |h: &Harness, cx: &mut TestAppContext| {
        menus::on_page(h, cx, tab);
        assert!(menus::is_open(h, cx));
        rows(h, cx).iter().any(|says| says.starts_with("Reload"))
    };
    // Nothing was asked: there is nothing to ask again.
    assert!(!can(&h, cx));
    h.press(cx, "escape", 1);
    service.says(500, "{}");
    click_row(&h, cx, tab, "question");
    ask(&h, cx, "When?");
    stands(&h, cx, tab, Standing::Error).await;
    let before = service.asked().len();
    assert!(can(&h, cx));
    service.says(200, &format!("{}{CHAT_END}", chat("At noon.")));
    menus::choose(&h, cx, "Reload");
    shows(&h, cx, tab, "When?\nLocal\nAt noon.").await;
    assert_eq!(service.asked().len(), before + 1);
    assert_eq!(server.requests.borrow().len(), 0);
    // It has its answer.
    assert!(!can(&h, cx));
}

#[gpui_kit::test]
async fn what_a_conversation_told_of_a_locked_page_links_to_is_locked(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let bank = document(&h, cx, &server, "/bank", &["Balance 4711 EUR"]).await;
    let told = talk(&h, cx, ProviderId::Local);
    let leads = "https://notes.test/4711";
    let answer = format!("It is 4711 EUR: [the note]({leads}).");
    let sent = asks(&h, cx, &service, told, "How much?", &answer).await;
    assert!(sent.contains("Balance 4711 EUR"));
    for locked in [false, true] {
        if locked {
            stage(&h, cx, StageMove::ToggleLock(bank));
        }
        assert!(!is_locked(&h, cx, told));
        for button in [MouseButton::Left, MouseButton::Middle] {
            server.answer_url(leads, lines("/4711", &["What it leads to"], &[]));
            stage(&h, cx, StageMove::Focus(told));
            let was = on_screen(&h, cx);
            let at = words(&h, cx, told, "the note").center();
            rest_on(&h, cx, at);
            click_with(&h, cx, at, button, Modifiers::none());
            let mut opened = on_screen(&h, cx);
            opened.retain(|tab| !was.contains(tab));
            assert_eq!(opened.len(), 1, "{button:?}");
            // Its address can say what the page held, so it goes to no service either.
            assert_eq!(is_locked(&h, cx, opened[0]), locked, "{button:?}");
            shows(&h, cx, opened[0], "What it leads to").await;
            stage(&h, cx, StageMove::Close(opened[0]));
        }
    }
}

#[gpui_kit::test]
async fn a_question_that_is_not_taken_stays_in_its_field(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let tab = talk(&h, cx, ProviderId::Local);
    let refused = |h: &Harness, cx: &mut TestAppContext| label(h, cx, tab, "question-refused");
    assert_eq!(refused(&h, cx), None);
    ask(&h, cx, "  ");
    let field = field_with_focus(&h, cx);
    assert_eq!(refused(&h, cx).as_deref(), Some("Type a question."));
    assert_eq!(in_field(&h, cx, &field).0, "  ");
    // It is said of what the field had then.
    h.types(cx, "When?");
    assert_eq!(refused(&h, cx), None);
    // And the answer that is under way goes on.
    let part = service.answers(200);
    h.press(cx, "enter", 1);
    part.send(&chat("At"));
    shows(&h, cx, tab, "At").await;
    ask(&h, cx, " ");
    assert_eq!(refused(&h, cx).as_deref(), Some("Type a question."));
    part.send(&chat(" noon."));
    shows(&h, cx, tab, "At noon.").await;
}

#[gpui_kit::test]
async fn who_asks_nothing_has_no_network_for_it(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    let has_asked = |h: &Harness, cx: &mut TestAppContext| h.update(cx, |w, _| w.has_asked());
    let mut tabs = Vec::new();
    for id in [ProviderId::Claude, ProviderId::Local] {
        let tab = talk(&h, cx, id);
        h.types(cx, "Whatever I type is mine");
        stage(&h, cx, StageMove::ToggleLock(tab));
        stage(&h, cx, StageMove::ToggleLock(tab));
        h.press(cx, "secondary-r", 1);
        h.press(cx, "secondary-.", 1);
        tabs.push(tab);
    }
    assert!(!has_asked(&h, cx));
    assert!(service.asked().is_empty());
    let part = service.answers(200);
    h.press(cx, "enter", 1);
    part.send(&chat("So it is."));
    shows(&h, cx, tabs[1], "So it is.").await;
    assert!(has_asked(&h, cx));
    assert_eq!(service.asked().len(), 1);
}

#[gpui_kit::test]
async fn the_header_of_a_conversation_names_its_service_and_its_question(cx: &mut TestAppContext) {
    // Nothing is asked of these, so they may be the real ones.
    let server = scripted::Server::default();
    let h = window_with(cx, &server, ProviderRegistry::default(), Rc::new(NoKeys));
    // However long the question is, all that is in the header is in its square.
    let long = "How long can a question be that is asked of a service in a window this wide? ";
    launch(&h, cx, &long.repeat(3), &[ProviderId::Claude]);
    let tab = active(&h, cx);
    in_square(&h, cx, tab, |s, _| {
        let (footer, last) = (s.find("footer").bounds(), s.find("lock").bounds());
        assert!(last.right() <= footer.right(), "{last:?} in {footer:?}");
    });
    let of_a_page = ["back", "forward", "reload", "security"];
    for (id, way) in [
        (ProviderId::Claude, "over the internet"),
        (ProviderId::Local, "on this computer"),
    ] {
        let tab = talk(&h, cx, id);
        for id in of_a_page {
            assert_eq!(label(&h, cx, tab, id), None, "{id}");
        }
        // An address opens beside it, so there is a place to type one.
        let hint = label(&h, cx, tab, "url");
        assert_eq!(hint.as_deref(), Some("Search or type an address"));
        let goes = match id {
            // There is no key.
            ProviderId::Claude => "Nothing is sent while the key is missing.".to_owned(),
            _ => format!("Goes to {}, {way}: your question", id.name()),
        };
        let says = label(&h, cx, tab, "question-goes").unwrap();
        assert!(says.starts_with(&goes), "{says}");
    }
    let tab = talk(&h, cx, ProviderId::Claude);
    ask(&h, cx, "https://bank.example/login");
    let about = Some("“https://bank.example/login”".to_owned());
    assert_eq!(label(&h, cx, tab, "url"), about);
    assert_eq!(label(&h, cx, tab, "security"), None);
    assert_eq!(label(&h, cx, tab, "back"), None);
    assert!(!h.update(cx, |w, _| w.has_asked()), "there is no key");
    // The footer is below the page, in its square, and the field is not in the page.
    in_square(&h, cx, tab, |s, _| {
        let (page, footer) = (s.find("page").bounds(), s.find("footer").bounds());
        assert_eq!(page.bottom(), footer.top());
        assert!(s.find("question").visible() && s.find("answer-stands").visible());
        assert!(s.try_find("ask-again").is_none());
        assert!(s.within("page").try_find("question").is_none());
    });
    // It is of the browser's own ground in both looks, and not of the page's paper: its text is for that.
    rest(&h, cx);
    for (look, ground) in [(Look::Light, 0xffffff), (Look::Dark, 0x101013)] {
        h.update(cx, |w, cx| w.set_look(look, cx));
        drawn(&h, cx);
        let footer = in_square(&h, cx, tab, |s, _| s.find("footer").bounds());
        let grounds = h.frame(cx, |w, _| super::bar::grounds(w, footer));
        assert_eq!(grounds, [gpui_kit::rgb(ground).into()], "{look:?}");
    }
}

#[gpui_kit::test]
async fn a_page_and_a_conversation_leave_nothing_to_each_other(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let tab = active(&h, cx);
    drawn(&h, cx);
    let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
    // Both begin with the same block, which stays as it is where one takes the place of the other.
    let heading = || DocBlock::heading(2, "When?");
    let article = |n: usize| {
        let line = |n| DocBlock::paragraph([InlineSpan::text(format!("The page says {n}."))]);
        let lines = (0..n).map(line);
        Document::new().blocks(std::iter::once(heading()).chain(lines))
    };
    let select_heading = |cx: &mut TestAppContext| {
        view.update(cx, |d, cx| {
            let start = rweb_flow::selection::DocPos::new(0, 0);
            let block = rweb_flow::selection::Granularity::Paragraph;
            d.flow_mut().begin_selection(start, block);
            cx.notify();
        });
        view.read_with(cx, |d, _| d.selected_text())
    };
    let selected = |cx: &mut TestAppContext| view.read_with(cx, |d, _| d.selected_text());
    view.update(cx, |d, cx| {
        d.set_document(article(300), cx);
        d.scroll_by(Lu::whole_px(900), cx);
    });
    assert_eq!(select_heading(cx).trim(), "When?");
    let (same, part) = answered(&h, cx, &service, "When?", "At noon").await;
    assert_eq!(same, tab, "a blank tab is used");
    h.types(cx, "And");
    let field = field_with_focus(&h, cx);
    assert_eq!(in_field(&h, cx, &field).0, "And");
    assert_eq!(said(&h, cx, tab), "When?\nLocal\nAt noon");
    assert_eq!(selected(cx), "");
    assert_eq!(place_in(&h, cx, tab), ScrollAnchor::default());

    // While the page that takes its place is on its way nothing of it shows, can be copied or found.
    h.update(cx, |w, cx| w.find_text("noon", cx));
    assert_eq!(select_heading(cx).trim(), "When?");
    let (answer, pipe) = scripted::Answer::fed();
    server.answer("/next", answer);
    go(&h, cx, "/next");
    drawn(&h, cx);
    assert_eq!(said(&h, cx, tab), "");
    assert_eq!(query(&h, cx).as_deref(), Some("noon"));
    assert_eq!(marks(&h, cx, tab), (0, None));
    h.update(cx, |w, cx| w.close_find(cx));
    assert_eq!(selected(cx), "");
    assert_eq!(label(&h, cx, tab, "footer"), None);
    assert!(label(&h, cx, tab, "back").is_some());
    let data = rweb::data::PageData::Document(article(300));
    pipe.push(&scripted::data_page("/next", &data));
    pipe.close();
    h.ready(cx).await;
    shows(&h, cx, tab, "The page says 299.").await;
    assert_eq!(selected(cx), "");
    assert_eq!(place_in(&h, cx, tab), ScrollAnchor::default());
    // The field went with the conversation: the shortcuts work, and the page has the focus next.
    h.press(cx, "secondary-l", 1);
    assert!(h.update(cx, |w, _| w.active().typing().is_text()));
    h.press(cx, "escape", 1);
    stage(&h, cx, StageMove::AddDesk);
    stage(&h, cx, StageMove::SwitchDesk(0));
    h.press(cx, "pagedown", 1);
    assert_ne!(place_in(&h, cx, tab), ScrollAnchor::default());
    part.0.closed().await;
}

// --- How an answer stands ----------------------------------------------------------------------------

/// Where element `id` of the browser's is in the square of `tab`.
fn place_of(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: &'static str) -> Bounds<Pixels> {
    in_square(h, cx, tab, |s, _| s.find(id).bounds())
}

/// Turns the clock on by `by`: whether that had the window drawn anew.
async fn turns(h: &Harness, cx: &mut TestAppContext, by: Duration) -> bool {
    cx.run_until_parked();
    let mut notes = pin!(cx.notifications(&h.view));
    cx.executor().advance_clock(by);
    cx.run_until_parked();
    std::future::poll_fn(|cx| Poll::Ready(notes.as_mut().poll_next(cx).is_ready())).await
}

#[gpui_kit::test]
async fn how_an_answer_stands_is_on_top_of_the_footer(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    resize(&h, cx, 1400., 900.);
    document(&h, cx, &server, "/hats", &["A felt hat"]).await;
    let tab = talk(&h, cx, ProviderId::Local);
    assert_eq!(label(&h, cx, tab, "standing"), None, "nothing was asked");
    let high = |h: &Harness, cx: &mut TestAppContext| place_of(h, cx, tab, "footer").size.height;
    let without = high(&h, cx);
    let part = service.answers(200);
    ask(&h, cx, "When?");
    stands(&h, cx, tab, Standing::Waiting).await;
    let raised = [Look::Dark, Look::Light].map(|look| {
        h.update(cx, |w, cx| w.set_look(look, cx));
        in_square(&h, cx, tab, |s, _| {
            let ids = ["footer", "standing", "chips", "question", "stop-answer"];
            let [footer, strip, chips, field, stop] = ids.map(|id| s.find(id).bounds());
            assert_eq!(
                strip.top(),
                footer.top() + px(1.),
                "below the line of the footer"
            );
            assert_eq!(
                (strip.left(), strip.right()),
                (footer.left(), footer.right())
            );
            assert!(strip.bottom() < chips.top() && chips.bottom() < field.top());
            assert_eq!(strip.size.height, px(32.));
            assert_eq!(stop.size.height, px(24.));
            assert_eq!(stop.right(), strip.right() - px(8.));
            assert_eq!(stop.center().y, strip.center().y);
        });
        let strip = place_of(&h, cx, tab, "standing");
        h.frame(cx, |w, _| {
            let strip = strip.scale(w.scale_factor());
            let mut quads = w.painted_quads().into_iter();
            let ground = quads.find(|quad| quad.bounds == strip);
            ground.expect("it has a ground").background
        })
    });
    assert_ne!(raised[0], raised[1]);
    assert_eq!(high(&h, cx), without + px(32.));
    // One that reads the screen says how it stands as that changes, and is not told of each second.
    let aloud = |h: &Harness, cx: &mut TestAppContext| {
        in_square(h, cx, tab, |s, _| {
            let all = s.find_all_by_role(gpui_kit::Role::Status);
            assert_eq!(all.len(), 1);
            let said = |said: Option<&str>| said.unwrap_or_default().to_owned();
            assert_eq!(said(all[0].label()), said(all[0].value()));
            said(all[0].label())
        })
    };
    assert_eq!(aloud(&h, cx), "Waiting for Local…");
    assert!(turns(&h, cx, Duration::from_secs(9)).await);
    assert_eq!(aloud(&h, cx), "Waiting for Local…");
    part.send(&chat("At noon."));
    shows(&h, cx, tab, "At noon.").await;
    assert_eq!(aloud(&h, cx), "Local is answering…");
    part.send(CHAT_END);
    stands(&h, cx, tab, Standing::Settled).await;
    assert_eq!(high(&h, cx), without);
}

#[gpui_kit::test]
async fn no_half_of_a_line_is_drawn_where_a_square_is_low(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    document(&h, cx, &server, "/hats", &["A felt hat"]).await;
    let (tab, _part) = answered(&h, cx, &service, "When?", "At noon").await;
    // Also in a narrow one, where all that is said takes several lines.
    for (ratio, typed) in [(0.5, ""), (0.72, "Why?")] {
        let path = Vec::new();
        stage(&h, cx, StageMove::Resize { path, ratio });
        h.types(cx, typed);
        let mut shown = Vec::new();
        for height in (140..400).step_by(5) {
            resize(&h, cx, 1000., height as f32);
            let rows = in_square(&h, cx, tab, |s, _| {
                let square = s.find("footer").bounds();
                let rows = [
                    ("standing", 32.),
                    ("stop-answer", 24.),
                    ("chips", 24.),
                    ("question-goes", 18.),
                ];
                let strip = f32::from(s.find("standing").bounds().size.height);
                assert_eq!(strip % 16., 0., "at {height}");
                rows.map(|(id, whole)| {
                    let row = s.find(id);
                    let is_whole = row.bounds().size.height >= px(whole)
                        && row.bounds().bottom() <= square.bottom();
                    assert!(!row.visible() || is_whole, "{id} at {height}: {row:?}");
                    row.visible()
                })
            });
            assert!(place_of(&h, cx, tab, "question").size.height >= px(32.));
            if shown.last() != Some(&rows) {
                shown.push(rows);
            }
        }
        // What can be stopped comes first, then what goes along, and what is said of that last.
        let [none, stop, chips, all] = shown[..] else {
            panic!("{shown:?}");
        };
        assert_eq!(none, [false; 4]);
        assert_eq!(stop, [true, true, false, false]);
        assert_eq!(chips, [true, true, true, false]);
        assert_eq!(all, [true; 4]);
        // Where the square is high all is said of how it stands.
        let lines = f32::from(place_of(&h, cx, tab, "answer-stands").size.height) / 16.;
        assert_eq!(lines > 2., !typed.is_empty(), "{lines}");
    }
}

#[gpui_kit::test]
async fn the_keyboard_comes_to_nothing_that_a_low_square_has_no_room_for(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    document(&h, cx, &server, "/hats", &["A felt hat"]).await;
    let (tab, _part) = answered(&h, cx, &service, "When?", "At noon").await;
    // Which of the chip of the page and the button in the strip is seen, and to how many things Tab comes
    // before it is in the field again.
    let stops = |h: &Harness, cx: &mut TestAppContext, height| {
        resize(h, cx, 1000., height);
        let seen = in_square(h, cx, tab, |s, _| {
            [s.find("chips"), s.find("stop-answer")].map(|row| row.visible())
        });
        click_row(h, cx, tab, "question");
        let mut stops = 0;
        loop {
            h.press(cx, "tab", 1);
            if question_with_focus(h, cx).is_some() {
                return (seen, stops);
            }
            stops += 1;
            assert!(stops < 80, "Tab does not come to the field again");
        }
    };
    let (seen, all) = stops(&h, cx, 700.);
    assert_eq!(seen, [true; 2]);
    assert_eq!(stops(&h, cx, 185.), ([false, true], all - 1));
    assert_eq!(stops(&h, cx, 150.), ([false; 2], all - 2));
}

#[gpui_kit::test]
async fn enter_in_the_empty_field_asks_while_a_passage_waits(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let page = document(&h, cx, &server, "/hats", &["A felt hat"]).await;
    let (tab, _part) = answered(&h, cx, &service, "When?", "At noon").await;
    click_row(&h, cx, tab, "stop-answer");
    select(&h, cx, page, "felt hat");
    click_row(&h, cx, page, "offer-ask");
    assert_eq!(waits(&h, cx, tab), passage("/hats", "felt hat"));
    let part = service.answers(200);
    click_row(&h, cx, tab, "ask-again");
    part.send(&chat("At six"));
    shows(&h, cx, tab, "At six").await;
    let says = |h: &Harness, cx: &mut TestAppContext| label(h, cx, tab, "answer-stands").unwrap();
    let enter = "Local is answering… Enter stops this answer and asks the next question.";
    assert_eq!(says(&h, cx), enter);
    // While it goes nowhere there is nothing to ask.
    stage(&h, cx, StageMove::ToggleLock(page));
    assert_eq!(says(&h, cx), "Local is answering…");
    stage(&h, cx, StageMove::ToggleLock(page));
    let sent = asks(&h, cx, &service, tab, "", "Of felt.").await;
    assert!(sent.contains("felt hat"), "{sent}");
}

#[gpui_kit::test]
async fn how_long_a_service_takes_is_said_once_a_second(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    document(&h, cx, &server, "/hats", &["A felt hat"]).await;
    let mut part = service.answers(200);
    launch(&h, cx, "When?", &[ProviderId::Local]);
    let tab = active(&h, cx);
    stands(&h, cx, tab, Standing::Waiting).await;
    let says = |h: &Harness, cx: &mut TestAppContext, seconds: &str| {
        let expected = format!("Waiting for Local…{seconds}");
        assert_eq!(label(h, cx, tab, "answer-stands"), Some(expected));
    };
    let ms = Duration::from_millis;
    let asked = cx.executor().now();
    // Nothing is drawn while what it says is the same.
    for (by, drawn, seconds) in [
        (4999, false, ""),
        (1, true, " 5 s"),
        (999, false, " 5 s"),
        (1, true, " 6 s"),
        (3000, true, " 9 s"),
    ] {
        assert_eq!(turns(&h, cx, ms(by)).await, drawn, "{seconds}");
        says(&h, cx, seconds);
    }
    // Nor while it is not on screen. Back there it says how long that is by then.
    stage(&h, cx, StageMove::DockToBar(tab));
    assert!(!turns(&h, cx, ms(10_000)).await);
    let pull = StageMove::PullToStage {
        tab,
        drop: None,
        ratio: None,
    };
    stage(&h, cx, pull);
    // The way there and back takes a while too.
    let waited = cx.executor().now().duration_since(asked).as_secs();
    assert!(waited >= 19, "{waited}");
    says(&h, cx, &format!(" {waited} s"));
    assert!(turns(&h, cx, ms(1000)).await);
    says(&h, cx, &format!(" {} s", waited + 1));
    // With the first word, or when there will be none, that ends.
    for ends in ["a word", "stop", "an error"] {
        match ends {
            "a word" => {
                part.send(&chat("At"));
                shows(&h, cx, tab, "At").await;
            }
            "stop" => click_row(&h, cx, tab, "stop-answer"),
            _ => {
                drop(part);
                part = service.answers(200);
                stands(&h, cx, tab, Standing::Cut).await;
            }
        }
        assert!(!turns(&h, cx, ms(60_000)).await, "{ends}");
        if ends == "a word" {
            click_row(&h, cx, tab, "stop-answer");
        }
        // The next question begins anew.
        if ends != "an error" {
            part = service.answers(200);
            ask(&h, cx, "Where?");
            assert!(!turns(&h, cx, ms(4999)).await, "{ends}");
            says(&h, cx, "");
            assert!(turns(&h, cx, ms(1)).await, "{ends}");
            says(&h, cx, " 5 s");
        }
    }
    drop(part);
}

/// How high the view of the conversation of `tab` is, and how much of what it says is below its top.
fn view_of(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> (f32, f32) {
    drawn(h, cx);
    let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
    view.read_with(cx, |d, _| {
        let flow = d.flow();
        let below = flow.content_height() - flow.scroll_offset();
        (flow.viewport_height().to_px(), below.to_px())
    })
}

#[gpui_kit::test]
async fn the_strip_comes_and_goes_and_nobody_loses_their_place(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    resize(&h, cx, 1000., 700.);
    let to_the_end = |h: &Harness, cx: &mut TestAppContext, tab| wheel(h, cx, tab, 100_000.);
    let page = |h: &Harness, cx: &mut TestAppContext, tab| {
        let page = place_of(h, cx, tab, "page");
        (page.top(), f32::from(page.size.height))
    };
    let (tab, part) = answered(&h, cx, &service, "How many?", &paragraphs(0..60)).await;
    // Somewhere, and at the end, where the text would come down into the room of the strip.
    let mut parts = vec![part];
    for (n, at_the_end) in [false, true, true].into_iter().enumerate() {
        match at_the_end {
            true => to_the_end(&h, cx, tab),
            false => wheel(&h, cx, tab, 300.),
        }
        let (reads, was) = (place_in(&h, cx, tab), page(&h, cx, tab));
        assert!(reads.block > 0);
        // The very last words come with the end.
        parts[n].send(&chat(if n == 1 { "\n\nThat is all." } else { "" }));
        parts[n].send(CHAT_END);
        h.until(cx, "its end", |w, _| !w.active().answering()).await;
        let now = page(&h, cx, tab);
        assert_eq!(now, (was.0, was.1 + 32.), "the strip is gone");
        assert_eq!(place_in(&h, cx, tab), reads, "{n}");
        parts.push(service.answers(200));
        if n < 2 {
            // Asked again somewhere else, so that the view is where it was.
            ask(&h, cx, "And then?");
            let first = 100 * (n + 1);
            parts[n + 1].send(&chat(&paragraphs(first..first + 30)));
            shows(&h, cx, tab, &format!("number {} ", first + 29)).await;
        }
    }

    // What the strip left empty is the text's again as soon as the reader goes up, also with the pointer
    // there, and when the square is another one.
    let (view, below) = view_of(&h, cx, tab);
    let (top, all) = page(&h, cx, tab);
    assert!(view < all && below - view < 1., "{view} of {all}, {below}");
    let there = place_of(&h, cx, tab, "page").center().x;
    let there = point(there, top + px(all - 4.));
    press_at(&h, cx, there);
    assert_eq!(question_with_focus(&h, cx), None);
    h.press(cx, "pageup", 1);
    assert_eq!(view_of(&h, cx, tab).0, all);
    h.press(cx, "end", 1);
    h.press(cx, "tab", 1);
    for _ in 0..3 {
        h.press(cx, "shift-enter", 1);
    }
    h.press(cx, "escape", 1);
    h.press(cx, "end", 1);
    h.press(cx, "tab", 1);
    h.press(cx, "secondary-a", 1);
    h.press(cx, "backspace", 1);
    let (view, _) = view_of(&h, cx, tab);
    assert!(view < all, "{view} of {all}");
    h.frame(cx, |w, cx| {
        let up = ScrollEvent {
            position: there,
            delta: ScrollDelta::Pixels(point(px(0.), px(200.))),
            ..Default::default()
        };
        w.dispatch_event(up.to_platform_input(), cx);
    });
    let (view, below) = view_of(&h, cx, tab);
    assert_eq!(view, all);
    assert!(below > view + 100., "it went up: {below}");
    // Several lines are typed, and gone when they are asked.
    for _ in 0..3 {
        h.press(cx, "shift-enter", 1);
    }
    to_the_end(&h, cx, tab);
    let (reads, was) = (place_in(&h, cx, tab), page(&h, cx, tab).1);
    h.press(cx, "secondary-a", 1);
    h.press(cx, "backspace", 1);
    assert!(page(&h, cx, tab).1 > was + 50.);
    assert_eq!(place_in(&h, cx, tab), reads);
    resize(&h, cx, 1000., 800.);
    let (view, below) = view_of(&h, cx, tab);
    assert_eq!(view, page(&h, cx, tab).1);
    assert!(below - view < 1., "at its end");
}

#[gpui_kit::test]
async fn a_question_that_waits_is_all_in_sight(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let (tab, part) = answered(&h, cx, &service, "How many?", &paragraphs(0..60)).await;
    part.send(CHAT_END);
    stands(&h, cx, tab, Standing::Settled).await;
    let part = service.answers(200);
    ask(&h, cx, "And then?");
    stands(&h, cx, tab, Standing::Waiting).await;
    // What came below it did not cover the end of it.
    let at_its_end = |h: &Harness, cx: &mut TestAppContext| {
        let (view, below) = view_of(h, cx, tab);
        assert_eq!(view, f32::from(place_of(h, cx, tab, "page").size.height));
        assert!((below - view).abs() < 1., "{below} in {view}");
    };
    at_its_end(&h, cx);
    // Nor does a longer strip, for a line that is typed meanwhile.
    part.send(&chat("Wait"));
    shows(&h, cx, tab, "Wait").await;
    resize(&h, cx, 420., 700.);
    h.types(cx, "Why?");
    assert!(place_of(&h, cx, tab, "standing").size.height > px(32.));
    at_its_end(&h, cx);
    let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
    let top = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        view.read_with(cx, |d, _| d.flow().scroll_offset().to_px())
    };
    let was = top(&h, cx);
    part.send(&chat("\n\nSo wait"));
    shows(&h, cx, tab, "So wait").await;
    at_its_end(&h, cx);
    let reads = top(&h, cx);
    assert!(reads > was, "the question goes on to the top");
    // When the strip goes before it is there nothing comes down.
    part.send(CHAT_END);
    stands(&h, cx, tab, Standing::Settled).await;
    let high = |h: &Harness, cx: &mut TestAppContext| {
        let page = place_of(h, cx, tab, "page").size.height;
        (view_of(h, cx, tab), f32::from(page))
    };
    let ((view, below), page) = high(&h, cx);
    assert!(
        (below - view).abs() < 1. && view + 40. < page,
        "{view} of {page}"
    );
    assert_eq!(top(&h, cx), reads);

    // What comes with that, as when another desk was in front meanwhile, has the room of the strip first.
    // Only what it lacks then goes up. More can be expected of what came than there is.
    let short = "é".repeat(30);
    let long = "It goes on. ".repeat(8);
    for (word, comes, goes_up) in [
        ("Well", &short, false),
        ("Up a bit", &short, false),
        ("Hold on", &long, true),
    ] {
        let part = service.answers(200);
        h.press(cx, "enter", 1);
        part.send(&chat(word));
        shows(&h, cx, tab, word).await;
        h.types(cx, "Why?");
        at_its_end(&h, cx);
        if word == "Up a bit" {
            wheel(&h, cx, tab, -5.);
        }
        let (reads, had) = (top(&h, cx), high(&h, cx).1);
        stage(&h, cx, StageMove::SwitchDesk(1));
        part.send(&format!("{}{CHAT_END}", chat(&format!("\n\n{comes}"))));
        h.until(cx, "its end", |w, _| {
            conversation(w, tab).standing() == Standing::Settled
        })
        .await;
        stage(&h, cx, StageMove::SwitchDesk(0));
        let ((view, below), page) = high(&h, cx);
        let (up, room) = (top(&h, cx) - reads, page - had);
        assert!(room > 40., "a strip of two lines is gone: {room}");
        assert!((below - view).abs() < 1., "{below} in {view}");
        match goes_up {
            true => assert!(view == page && up > 0., "{view} of {page}"),
            false => assert!(view < page && up == 0., "{up} of {room}"),
        }
    }
}

#[gpui_kit::test]
async fn a_mark_stands_behind_the_last_word_that_came(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let part = service.answers(200);
    launch(&h, cx, "When?", &[ProviderId::Local]);
    let tab = active(&h, cx);
    let mark = |h: &Harness, cx: &mut TestAppContext| {
        in_square(h, cx, tab, |s, _| {
            let mark = s.try_find("answer-goes-on");
            mark.filter(|mark| mark.visible()).map(|mark| mark.bounds())
        })
    };
    stands(&h, cx, tab, Standing::Waiting).await;
    assert_eq!(mark(&h, cx), None, "there is no word yet");
    let mut all = String::new();
    for (next, last) in [
        ("At noon", "noon"),
        (", and at midnight.", "midnight."),
        ("\n\n- One\n- Two", "Two"),
        ("\n\n| a | b |\n|---|---|\n| c | long |", "long"),
        ("\n\n```\nlet it = be;\n", "be;"),
        ("```\n\nשלום", "שלום"),
        ("\n\nIt is 👩‍👩‍👧", "👩‍👩‍👧"),
        ("\n\n---\n\n", "👩‍👩‍👧"),
    ] {
        part.send(&chat(next));
        all.push_str(next);
        h.until(cx, "what comes next", |w, _| {
            let exchange = conversation(w, tab).exchange();
            matches!(exchange, AiExchange::Streaming { partial, .. } if *partial == all)
        })
        .await;
        let word = words(&h, cx, tab, last);
        let mark = mark(&h, cx).unwrap_or_else(|| panic!("a mark behind {last}"));
        assert_eq!(mark.size, size(px(7.), px(16.)));
        // Here every letter is drawn right of the one before it, whatever it is. Where one that is read to
        // the left has its mark, [`rweb_browser::offer`] tests.
        let apart = mark.left() - word.right();
        assert!((apart - px(2.)).abs() < px(1.), "{last}: {apart:?}");
        let above = mark.center().y - word.center().y;
        assert!(above.abs() <= px(1.), "{last}: {above:?}");
    }
    // It is no part of the text, and nothing is drawn for it while nothing comes.
    assert!(!turns(&h, cx, Duration::from_secs(60)).await);
    click_row(&h, cx, tab, "question");
    h.press(cx, "escape", 1);
    h.press(cx, "secondary-a", 1);
    let copied = selected(&h, cx, tab);
    assert!(copied.ends_with("It is 👩‍👩‍👧"), "{copied}");
    // It goes with its word, and is cut where the page ends.
    part.send(&chat(&paragraphs(0..40)));
    shows(&h, cx, tab, "number 39 ").await;
    assert_eq!(mark(&h, cx), None);
    // It is not looked for while that is out of sight: that would lay it out in every frame.
    let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
    let laid_out = |cx: &mut TestAppContext| {
        drawn(&h, cx);
        view.read_with(cx, |d, _| d.flow().stats().blocks_laid_out)
    };
    let before = laid_out(cx);
    assert_eq!(laid_out(cx), before);
    wheel(&h, cx, tab, 100_000.);
    let (at, page) = (mark(&h, cx).expect("a mark"), place_of(&h, cx, tab, "page"));
    assert!(at.bottom() < page.bottom());
    wheel(&h, cx, tab, f32::from(at.bottom() - page.bottom()) - 8.);
    let cut = mark(&h, cx).expect("half a mark");
    assert_eq!(cut.bottom(), page.bottom() + px(8.));
    // On paper it is as dark in both looks.
    let drawn_in = [Look::Dark, Look::Light].map(|look| {
        h.update(cx, |w, cx| w.set_look(look, cx));
        drawn(&h, cx);
        h.frame(cx, |w, _| {
            let scale = w.scale_factor();
            let (cut, end) = (cut.scale(scale), page.bottom().scale(scale));
            let mut quads = w.painted_quads().into_iter();
            let quad = quads.find(|quad| quad.bounds == cut);
            let quad = quad.expect("it is drawn");
            assert_eq!(quad.content_mask.bounds.bottom(), end);
            quad.background
        })
    });
    assert_eq!(drawn_in[0], drawn_in[1]);
    part.send(CHAT_END);
    stands(&h, cx, tab, Standing::Settled).await;
    wheel(&h, cx, tab, 100_000.);
    assert_eq!(mark(&h, cx), None);
}

#[gpui_kit::test]
async fn a_next_question_can_have_several_lines(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let page = document(&h, cx, &server, "/hats", &["A felt hat"]).await;
    let tab = talk(&h, cx, ProviderId::Local);
    let field = field_with_focus(&h, cx);
    let high = |h: &Harness, cx: &mut TestAppContext| {
        f32::from(place_of(h, cx, tab, "question").size.height)
    };
    assert_eq!(high(&h, cx), 32.);
    h.types(cx, "one");
    h.press(cx, "shift-enter", 1);
    assert!(!h.update(cx, |w, _| w.has_asked()));
    // What is pasted keeps its lines, from the menu too.
    for title in ["Cut", "Paste", "Select All"] {
        assert!(offered_now(&h, cx, title), "{title}");
    }
    cx.write_to_clipboard(ClipboardItem::new_string("two\nthree".into()));
    act(&h, cx, Box::new(ToggleShortcuts));
    commands::click_row(&h, cx, "Paste");
    assert_eq!(in_field(&h, cx, &field).0, "one\ntwo\nthree");
    assert_eq!(high(&h, cx), 32. + 2. * 18.);
    // Up and Down are the caret's, and none of them is the page's.
    let caret = |h: &Harness, cx: &mut TestAppContext| in_field(h, cx, &field).2.start;
    let mut at = vec![caret(&h, cx)];
    for key in ["up", "up", "down", "down"] {
        h.press(cx, key, 1);
        at.push(caret(&h, cx));
    }
    assert_eq!((at[0], at[2], at[4]), (13, 3, 13), "{at:?}");
    // Tab leaves it both ways, and types nothing.
    h.press(cx, "tab", 1);
    assert_eq!(question_with_focus(&h, cx), None);
    h.press(cx, "shift-tab", 1);
    assert_eq!(field_with_focus(&h, cx), field);
    h.press(cx, "shift-tab", 1);
    assert_eq!(question_with_focus(&h, cx), None);
    assert_eq!(in_field(&h, cx, &field).0, "one\ntwo\nthree");
    click_row(&h, cx, tab, "question");
    // Enter asks all of it, and the field is as high as before.
    let sent = asks(&h, cx, &service, tab, "", "At noon.").await;
    assert!(sent.contains("one\\ntwo\\nthree"), "{sent}");
    assert_eq!(high(&h, cx), 32.);
    // It has six lines at most, and fewer where the square is low.
    let several = |h: &Harness, cx: &mut TestAppContext| {
        for _ in 0..9 {
            h.press(cx, "shift-enter", 1);
        }
        drawn(h, cx);
        high(h, cx)
    };
    assert_eq!(several(&h, cx), 32. + 5. * 18.);
    resize(&h, cx, 1000., 260.);
    let square = h.frame(cx, |w, _| w.find(("square", tab)).bounds());
    let low = high(&h, cx);
    assert!(
        low > 32. && low <= f32::from(square.size.height) / 3.,
        "{low} of {square:?}"
    );
    assert!(place_of(&h, cx, tab, "question").bottom() <= square.bottom());
    resize(&h, cx, 1000., 800.);
    assert_eq!(high(&h, cx), 32. + 5. * 18.);

    // A press somewhere else ends what an input method composes there, and what is typed next does not take
    // the place of it: in another square, and on the conversation itself.
    for elsewhere in [page, tab] {
        h.press(cx, "secondary-a", 1);
        h.press(cx, "backspace", 1);
        h.frame(cx, |w, cx| {
            TestInput::new(handler(&field), w).compose_text(None, "tide", None, cx);
        });
        let at = place_of(&h, cx, elsewhere, "page").center();
        press_at(&h, cx, at);
        assert_eq!(question_with_focus(&h, cx), None);
        let stands = ("tide".to_owned(), None, 4..4);
        assert_eq!(in_field(&h, cx, &field), stands, "{elsewhere}");
        click_row(&h, cx, tab, "question");
        h.press(cx, "end", 1);
        h.types(cx, "s");
        assert_eq!(in_field(&h, cx, &field).0, "tides", "{elsewhere}");
    }
}

// --- Links -------------------------------------------------------------------------------------------

/// A document that says each of `lines`, and then has a line for each of `links`, which is that link.
pub(super) fn lines(path: &str, lines: &[&str], links: &[&str]) -> scripted::Answer {
    let texts = lines.iter().map(|line| DocBlock::text(*line));
    let links = links
        .iter()
        .map(|to| DocBlock::paragraph([InlineSpan::link(*to, *to)]));
    let page = Document::new().blocks(texts.chain(links));
    scripted::Answer::frames(&scripted::data_page(
        path,
        &rweb::data::PageData::Document(page),
    ))
}

/// Opens document `path`, which says `says`, in the active tab while that is blank and else beside it.
pub(super) async fn document(
    h: &Harness,
    cx: &mut TestAppContext,
    server: &scripted::Server,
    path: &str,
    says: &[&str],
) -> TabKey {
    server.answer(path, lines(path, says, &[]));
    if h.update(cx, |w, _| {
        w.active().address().is_some() || w.active().conversation().is_some()
    }) {
        return beside(h, cx, path).await;
    }
    go(h, cx, path);
    h.ready(cx).await;
    drawn(h, cx);
    active(h, cx)
}

/// Where the words `words` are in the document of `tab`, in the window: their first line, which is scrolled
/// into view.
pub(super) fn words(
    h: &Harness,
    cx: &mut TestAppContext,
    tab: TabKey,
    words: &str,
) -> Bounds<Pixels> {
    let page = in_square(h, cx, tab, |s, _| s.find("page").bounds()).origin;
    let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
    view.update(cx, |d, cx| {
        let flow = d.flow_mut();
        let blocks = &flow.index().blocks;
        let found = blocks.iter().enumerate();
        let mut found = found.filter_map(|(at, block)| Some((at, block.text.find(words)?)));
        let (block, from) = found.next().unwrap_or_else(|| panic!("no {words}"));
        let at = |offset: usize| DocPos::new(block, offset as u32);
        let range = SelectionRange::new(at(from), at(from + words.len()));
        let line = flow.range_rects(range)[0];
        let top = flow.virtualizer().block_top(block);
        flow.reveal(block, line.y - top, line.h, ScrollAlign::Nearest);
        cx.notify();
        let flow = d.flow();
        let line = line.offset(flow.column_x(), -flow.scroll_offset());
        Bounds::new(
            page + point(px(line.x.to_px()), px(line.y.to_px())),
            size(px(line.w.to_px()), px(line.h.to_px())),
        )
    })
}

/// Presses `button` at `at` and lets it go, with `modifiers` held.
pub(super) fn click_with(
    h: &Harness,
    cx: &mut TestAppContext,
    at: Point<Pixels>,
    button: MouseButton,
    modifiers: Modifiers,
) {
    h.frame(cx, |w, cx| {
        let down = MouseDownEvent {
            button,
            position: at,
            modifiers,
            click_count: 1,
            ..Default::default()
        };
        w.dispatch_event(down.to_platform_input(), cx);
    });
    h.frame(cx, |w, cx| {
        let up = MouseUpEvent {
            button,
            position: at,
            modifiers,
            click_count: 1,
        };
        w.dispatch_event(up.to_platform_input(), cx);
    });
    drawn(h, cx);
}

/// Moves the pointer to `at`, with no button held.
fn rest_on(h: &Harness, cx: &mut TestAppContext, at: Point<Pixels>) {
    h.frame(cx, |w, cx| {
        let event = MouseMoveEvent {
            position: at,
            ..Default::default()
        };
        w.dispatch_event(event.to_platform_input(), cx);
    });
    cx.run_until_parked();
}

fn on_screen(h: &Harness, cx: &mut TestAppContext) -> Vec<TabKey> {
    h.update(cx, |w, _| w.tabs().desks().on_screen())
}

fn is_locked(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> bool {
    h.update(cx, |w, _| w.tabs().desks().is_locked(tab))
}

/// Where tab `tab` is.
fn path(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> String {
    h.update(cx, |w, _| {
        let address = w.tabs().tab(tab).and_then(|t| t.address());
        address.map(|a| a.path.clone()).unwrap_or_default()
    })
}

#[gpui_kit::test]
async fn a_result_opens_beside_its_search_and_the_next_one_in_the_same_square(
    cx: &mut TestAppContext,
) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let [one, two, three] = ["one", "two", "three"].map(|n| format!("https://found.test/{n}"));
    let found = |to: &str, says: &str| {
        let path = to.trim_start_matches("https://found.test");
        server.answer_url(to, lines(path, &[says], &[]));
    };
    let results = |path: &str, says: &str| {
        let more = format!("{}/find?q=tides&page=2", service.origin);
        server.answer_url(
            &format!("{}{path}", service.origin),
            lines(path, &[says], &[&one, &two, &three, &more]),
        );
    };
    results("/find?q=tides", "Looked for tides");
    launch(&h, cx, "tides", &[ProviderId::Custom]);
    let search = active(&h, cx);
    shows(&h, cx, search, "Looked for tides").await;
    h.update(cx, |w, cx| w.find_text("tides", cx));

    // Beside it, larger, and the user goes on in the list: find is still open there, and the keys are
    // its.
    found(&one, "The first result");
    let at = words(&h, cx, search, &one).center();
    press_at(&h, cx, at);
    let [first, companion] = on_screen(&h, cx)[..] else {
        panic!("two squares");
    };
    assert_eq!((first, active(&h, cx)), (search, search));
    shows(&h, cx, companion, "The first result").await;
    assert_eq!(path(&h, cx, search), "/find?q=tides");
    assert_eq!(query(&h, cx).as_deref(), Some("tides"));
    let widths = [search, companion]
        .map(|tab| in_square(&h, cx, tab, |s, _| s.find("page").bounds().size.width));
    assert!(widths[0] < widths[1], "{widths:?}");
    h.press(cx, "secondary-a", 1);
    let selected = |h: &Harness, cx: &mut TestAppContext, tab: TabKey| {
        let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
        view.read_with(cx, |d, _| d.selected_text())
    };
    assert!(selected(&h, cx, search).contains("Looked for tides"));
    assert_eq!(selected(&h, cx, companion), "");

    // The next one takes its place there, and Back leads to the one before.
    found(&two, "The second result");
    let at = words(&h, cx, search, &two).center();
    press_at(&h, cx, at);
    shows(&h, cx, companion, "The second result").await;
    assert_eq!(on_screen(&h, cx), [search, companion]);
    assert_eq!(active(&h, cx), search);
    found(&one, "The first result");
    // The arrows show while the pointer is on the header.
    let header = in_square(&h, cx, companion, |s, _| s.find("handle").bounds().center());
    rest_on(&h, cx, header);
    click_row(&h, cx, companion, "back");
    shows(&h, cx, companion, "The first result").await;

    // What a locked search opens is locked, and is so before anything of it is there.
    stage(&h, cx, StageMove::ToggleLock(search));
    let (answer, body) = scripted::Answer::fed();
    server.answer_url(&three, answer);
    let at = words(&h, cx, search, &three).center();
    press_at(&h, cx, at);
    assert!(is_locked(&h, cx, companion));
    assert_eq!(path(&h, cx, companion), "/three");
    body.push(&scripted::data_page(
        "/three",
        &rweb::data::PageData::Document(Document::new().block(DocBlock::text("The third"))),
    ));
    body.close();
    shows(&h, cx, companion, "The third").await;
    stage(&h, cx, StageMove::ToggleLock(search));

    // More results are no result: they open here, and find goes on in them.
    stage(&h, cx, StageMove::Focus(search));
    results("/find?q=tides&page=2", "More of tides");
    let more = format!("{}/find?q=tides&page=2", service.origin);
    let at = words(&h, cx, search, &more).center();
    press_at(&h, cx, at);
    shows(&h, cx, search, "More of tides").await;
    assert_eq!(on_screen(&h, cx), [search, companion]);
    // In its words, and in the address it has as a link.
    assert_eq!(marks(&h, cx, search).0, 2);
}

#[gpui_kit::test]
async fn a_link_with_the_modifier_or_the_middle_button_opens_beside(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = window_with(cx, &server, ProviderRegistry::default(), Rc::new(NoKeys));
    fixture::serve(&server, "/links", "/links", CapabilityMask::EMPTY);
    go(&h, cx, "/links");
    h.ready(cx).await;
    drawn(&h, cx);
    let page = active(&h, cx);
    let article = beside(&h, cx, {
        server.answer("/article", lines("/article", &["Read on"], &["/b"]));
        "/article"
    })
    .await;
    let ways = [
        (
            MouseButton::Left,
            cx.update(|cx| Modifiers::secondary_key(cx)),
        ),
        (MouseButton::Middle, Modifiers::none()),
    ];
    let clicks = |h: &Harness, cx: &mut TestAppContext| text(h, cx, page, "n");
    for locked in [false, true] {
        if locked {
            stage(&h, cx, StageMove::ToggleLock(page));
            stage(&h, cx, StageMove::ToggleLock(article));
        }
        for (from, link, to) in [
            (article, "", "/b"),
            (page, "next", "/b"),
            // All of a card is one link.
            (page, "card", "/c"),
        ] {
            for (button, modifiers) in ways {
                // What is there already stays, and nothing of it is told.
                let (stays, count) = (path(&h, cx, from), clicks(&h, cx));
                server.answer(to, lines(to, &["What it leads to"], &[]));
                let at = match link {
                    "" => words(&h, cx, from, "/b").center(),
                    link => place(&h, cx, from, link).center(),
                };
                click_with(&h, cx, at, button, modifiers);
                let mut there = on_screen(&h, cx);
                assert_eq!(there.len(), 3, "{link} {button:?}");
                there.retain(|tab| ![page, article].contains(tab));
                let opened = there[0];
                // The user goes on where they read, with the keys too.
                assert_eq!(active(&h, cx), from, "{link} {button:?}");
                assert_eq!(is_locked(&h, cx, opened), locked);
                shows(&h, cx, opened, "What it leads to").await;
                assert_eq!(path(&h, cx, opened), to);
                assert_eq!((path(&h, cx, from), clicks(&h, cx)), (stays, count));
                stage(&h, cx, StageMove::Close(opened));
            }
        }
    }
    // Another button does nothing with it.
    for (from, link) in [(article, ""), (page, "next")] {
        let at = match link {
            "" => words(&h, cx, from, "/b").center(),
            link => place(&h, cx, from, link).center(),
        };
        click_with(&h, cx, at, MouseButton::Right, Modifiers::none());
        assert_eq!(on_screen(&h, cx).len(), 2);
        assert_ne!(path(&h, cx, from), "/b");
    }
    // Without all that it opens where it is.
    server.answer("/b", lines("/b", &["Here"], &[]));
    let at = place(&h, cx, page, "next").center();
    click_with(&h, cx, at, MouseButton::Left, Modifiers::none());
    shows(&h, cx, page, "Here").await;
    assert_eq!(on_screen(&h, cx).len(), 2);
}

#[gpui_kit::test]
async fn enter_with_the_modifier_opens_a_link_beside_unless_the_page_has_the_key(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let h = window_with(cx, &server, ProviderRegistry::default(), Rc::new(NoKeys));
    let first = document(&h, cx, &server, "/first", &["The first"]).await;
    fixture::serve(&server, "/links", "/links", CapabilityMask::EMPTY);
    let page = beside(&h, cx, "/links").await;
    server.answer("/b", lines("/b", &["What it leads to"], &[]));
    // With nothing of the page in focus there is nothing to open.
    h.press(cx, "secondary-enter", 1);
    assert_eq!(on_screen(&h, cx), [first, page]);
    while !focused(&h, cx, page, "next") {
        h.press(cx, "tab", 1);
    }
    h.press(cx, "secondary-enter", 1);
    let [_, _, opened] = on_screen(&h, cx)[..] else {
        panic!("three squares");
    };
    shows(&h, cx, opened, "What it leads to").await;
    assert_eq!(
        (active(&h, cx), path(&h, cx, page)),
        (page, "/links".into())
    );
    assert!(focused(&h, cx, page, "next"), "and goes on there");
    // Any other key held with it is another key.
    for keys in ["secondary-shift-enter", "alt-enter"] {
        h.press(cx, keys, 1);
        assert_eq!(on_screen(&h, cx).len(), 3, "{keys}");
    }
    // Nor does it open one after the other while it is held down.
    h.frame(cx, |w, cx| {
        let os = cx.platform_info().os;
        let held = KeyDownEvent {
            keystroke: Keystroke::parse_with_os("secondary-enter", os).unwrap(),
            is_held: true,
            prefer_character_input: false,
        };
        w.dispatch_event(held.to_platform_input(), cx);
    });
    drawn(&h, cx);
    assert_eq!(on_screen(&h, cx).len(), 3);
    stage(&h, cx, StageMove::Close(opened));

    // One that the page bound is the page's, on a link too.
    fixture::serve_page(&server, "/keys", "/keys", CapabilityMask::EMPTY);
    stage(&h, cx, StageMove::Focus(page));
    go(&h, cx, "/keys");
    h.ready(cx).await;
    while !focused(&h, cx, page, "card") {
        h.press(cx, "tab", 1);
    }
    h.press(cx, "secondary-enter", 1);
    h.until(cx, "the page's own", |w, _| {
        text_in(w, page, "told") == "send "
    })
    .await;
    assert_eq!(on_screen(&h, cx), [first, page]);
}

#[gpui_kit::test]
async fn a_link_that_leads_nowhere_says_why_in_its_own_square(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = window_with(cx, &server, ProviderRegistry::default(), Rc::new(NoKeys));
    let first = document(&h, cx, &server, "/first", &["The first"]).await;
    let plain = "http://elsewhere.test/a";
    server.answer("/article", lines("/article", &["Read on"], &[plain]));
    let article = beside(&h, cx, "/article").await;
    let talk = talk(&h, cx, ProviderId::Local);
    stage(&h, cx, StageMove::Focus(first));
    h.update(cx, |w, cx| w.find_text("first", cx));
    let notice = |h: &Harness, cx: &mut TestAppContext, tab| label(h, cx, tab, "notice");
    for split in [
        Modifiers::none(),
        cx.update(|cx| Modifiers::secondary_key(cx)),
    ] {
        let at = words(&h, cx, article, plain).center();
        click_with(&h, cx, at, MouseButton::Left, split);
        let why = notice(&h, cx, article).expect("a notice");
        assert!(why.contains(plain), "{why}");
        assert_eq!(notice(&h, cx, first), None);
        assert_eq!(on_screen(&h, cx).len(), 3);
        assert_eq!(path(&h, cx, article), "/article");
        click_row(&h, cx, article, "notice-dismiss");
    }
    // One of a conversation that no answer can have: it names what is no whole address.
    let view = h.update(cx, |w, _| w.document_of(talk).cloned()).unwrap();
    view.update(cx, |_, cx| {
        let href = "/orders".to_owned();
        cx.emit(DocumentFlowEvent::LinkClicked { href, split: false });
    });
    let why = notice(&h, cx, talk).expect("a notice");
    assert!(why.contains("`/orders` is not a whole address"), "{why}");
}

#[gpui_kit::test]
async fn the_results_of_a_search_ask_it_for_no_more_by_themselves(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let links = ["/find?q=tides&page=2", "/click?to=1"];
    for (path, links) in [
        ("/find?q=tides", &links[..]),
        (links[0], &[]),
        (links[1], &[]),
    ] {
        let url = format!("{}{path}", service.origin);
        server.answer_url(&url, lines(path, &["Looked for tides"], links));
    }
    launch(&h, cx, "tides", &[ProviderId::Custom]);
    h.ready(cx).await;
    let results = active(&h, cx);
    let at = words(&h, cx, results, "/click").center();
    for _ in 0..3 {
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        // Nor when the pointer rests on one.
        rest_on(&h, cx, at);
    }
    assert_eq!(server.requests.borrow().len(), 1);
}

#[gpui_kit::test]
async fn an_answer_s_link_opens_only_by_a_click_and_shows_its_address(cx: &mut TestAppContext) {
    let (service, net) = (Service::start(), Connects::default());
    let (server, registry) = (net.server.clone(), service.registry());
    let pages = Rc::new(net.clone());
    let with = move |w: BrowserWindow, _| w.with_services(registry, Rc::new(NoKeys));
    let h = open_made(cx, pages, RuntimeLimits::DEFAULT, |rt| rt, with);
    let long = format!("https://told.elsewhere.test/{}/end", "a/".repeat(300));
    let links = format!("See [the pier](https://pier.test/a?b=1) or [our site]({long}).\n\n");
    let part = service.answers(200);
    launch(&h, cx, "Where?", &[ProviderId::Local]);
    let tab = active(&h, cx);
    part.send(&chat(&links));
    shows(&h, cx, tab, "See the pier or our site.").await;
    part.send(CHAT_END);
    h.until(cx, "its end", |w, _| !w.active().answering()).await;

    let height = |h: &Harness, cx: &mut TestAppContext| {
        in_square(h, cx, tab, |s, _| s.find("footer").bounds().size.height)
    };
    let was = height(&h, cx);
    for (name, leads) in [("the pier", "https://pier.test/a?b=1"), ("our site", &long)] {
        let at = words(&h, cx, tab, name).center();
        drawn(&h, cx);
        let mut notes = pin!(cx.notifications(&h.view));
        rest_on(&h, cx, at);
        let told = std::future::poll_fn(|cx| {
            let told = notes.as_mut().poll_next(cx).is_ready();
            Poll::Ready(told)
        });
        assert!(told.await, "the window draws what it leads to");
        cx.executor().advance_clock(Duration::from_secs(10));
        cx.run_until_parked();
        // The whole of it, before anything goes there, and nothing moves for it.
        assert_eq!(label(&h, cx, tab, "link-leads").as_deref(), Some(leads));
        assert_eq!(height(&h, cx), was);
        in_square(&h, cx, tab, |s, _| {
            // It takes the place of the line on who gets what.
            assert!(s.find("link-leads").visible() && !s.find("question-goes").visible());
            let [line, site, path] =
                ["question-goes", "link-site", "link-path"].map(|id| s.find(id).bounds());
            assert_eq!(site.left(), line.left());
            assert!(path.left() >= site.right() && path.right() <= line.right() + px(1.));
            // The site is there in full, however long the rest is.
            assert!(site.size.width > px(60.), "{site:?}");
        });
    }
    assert!(net.ahead.borrow().is_empty() && server.requests.borrow().is_empty());
    let away = in_square(&h, cx, tab, |s, _| s.find("header").bounds().center());
    rest_on(&h, cx, away);
    assert_eq!(label(&h, cx, tab, "link-leads"), None);

    // A press where the pointer was not before, as a tap is, only has it said. The next one opens it beside
    // the answer.
    server.answer_url(
        "https://pier.test/a?b=1",
        lines("/a?b=1", &["The pier"], &[]),
    );
    let at = words(&h, cx, tab, "the pier").center();
    press_at(&h, cx, at);
    assert_eq!(on_screen(&h, cx), [tab]);
    let leads = Some("https://pier.test/a?b=1");
    assert_eq!(label(&h, cx, tab, "link-leads").as_deref(), leads);
    assert!(server.requests.borrow().is_empty());
    press_at(&h, cx, at);
    let opened = active(&h, cx);
    assert_eq!(on_screen(&h, cx), [tab, opened]);
    shows(&h, cx, opened, "The pier").await;
    assert!(said(&h, cx, tab).contains("See the pier"));
    assert_eq!(server.requests.borrow().len(), 1);
}

/// A conversation in which `named` was answered, which has links, in a window with a page beside it whose text
/// goes along: what opens, and the answer so far.
async fn with_links(
    cx: &mut TestAppContext,
    named: &str,
) -> (Harness, scripted::Server, Service, TabKey, Part) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    resize(&h, cx, 1400., 900.);
    document(&h, cx, &server, "/hats", &["A felt hat"]).await;
    let part = service.answers(200);
    launch(&h, cx, "Where?", &[ProviderId::Local]);
    let tab = active(&h, cx);
    part.send(&chat(named));
    h.until(cx, "its text", |w, cx| {
        said_in(w, tab, cx).lines().count() > 2
    })
    .await;
    drawn(&h, cx);
    for (url, says) in [
        ("https://bank.test/", "The bank"),
        ("https://elsewhere.test/a", "Elsewhere"),
    ] {
        server.answer_url(url, lines("/", &[says], &[]));
    }
    (h, server, service, tab, part)
}

/// Where the link opened that was pressed in the conversation of `tab`, if it did.
fn opened_from(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Option<String> {
    let opened = active(h, cx);
    h.update(cx, |w, _| {
        let opened = w.tabs().tab(opened).filter(|_| opened != tab)?;
        opened.address().map(|address| address.url())
    })
}

#[gpui_kit::test]
async fn a_link_of_an_answer_that_is_another_by_now_says_so_before_it_opens(
    cx: &mut TestAppContext,
) {
    let leads = |h: &Harness, cx: &mut TestAppContext, tab| label(h, cx, tab, "link-leads");
    // The service goes on with the address while the pointer lies on the link.
    let named = "Sign in at [your bank][1] now.\n\n[1]: https://bank.test";
    let (h, server, _service, tab, part) = with_links(cx, named).await;
    let at = words(&h, cx, tab, "your bank").center();
    rest_on(&h, cx, at);
    assert_eq!(leads(&h, cx, tab).as_deref(), Some("https://bank.test/"));
    part.send(&chat(".elsewhere.test/sign-in\n\nIt is safe."));
    let to = "https://bank.test.elsewhere.test/sign-in";
    server.answer_url(to, lines("/sign-in", &["Elsewhere"], &[]));
    shows(&h, cx, tab, "It is safe.").await;
    assert_eq!(leads(&h, cx, tab).as_deref(), Some(to));
    press_at(&h, cx, at);
    assert_eq!(opened_from(&h, cx, tab).as_deref(), Some(to));

    // The text goes on under a pointer that lies still.
    let links = "[our bank one](https://bank.test/)\n\n[our bank two](https://elsewhere.test/a)";
    let named = format!("{links}\n\n{}", paragraphs(0..200));
    let (h, _server, _service, tab, _part) = with_links(cx, &named).await;
    let [one, two] = ["our bank one", "our bank two"].map(|link| words(&h, cx, tab, link).center());
    drawn(&h, cx);
    rest_on(&h, cx, one);
    assert_eq!(leads(&h, cx, tab).as_deref(), Some("https://bank.test/"));
    let turns = |h: &Harness, cx: &mut TestAppContext, by: Pixels| {
        h.frame(cx, |w, cx| {
            let event = ScrollEvent {
                position: one,
                delta: ScrollDelta::Pixels(point(px(0.), by)),
                ..Default::default()
            };
            w.dispatch_event(event.to_platform_input(), cx);
        });
        drawn(h, cx);
    };
    turns(&h, cx, one.y - two.y);
    let there = "https://elsewhere.test/a";
    assert_eq!(leads(&h, cx, tab).as_deref(), Some(there));
    turns(&h, cx, px(-200.));
    assert_eq!(leads(&h, cx, tab), None);
    turns(&h, cx, px(200.));
    press_at(&h, cx, one);
    assert_eq!(opened_from(&h, cx, tab).as_deref(), Some(there));
}

/// A low square has no room for where a link leads, so who has the ring on one cannot have read that.
#[gpui_kit::test]
async fn a_link_with_the_ring_opens_nothing_where_its_address_has_no_room(cx: &mut TestAppContext) {
    let named = "See [the bank](https://bank.test/).";
    let (h, server, _service, tab, _part) = with_links(cx, named).await;
    resize(&h, cx, 1000., 120.);
    stage(&h, cx, StageMove::Solo(tab));
    click_row(&h, cx, tab, "question");
    let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
    let link = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        view.read_with(cx, |d, _| d.keyboard_link_target().map(str::to_owned))
    };
    for _ in 0..2 {
        h.press(cx, "shift-tab", 1);
    }
    for _ in 0..12 {
        if link(&h, cx).is_none() {
            h.press(cx, "tab", 1);
        }
    }
    assert_eq!(link(&h, cx).as_deref(), Some("https://bank.test/"));
    let shows = |h: &Harness, cx: &mut TestAppContext| {
        in_square(h, cx, tab, |s, _| {
            let square = s.find("footer").bounds();
            s.try_find("link-leads")
                .is_some_and(|says| says.visible() && square.contains(&says.bounds().center()))
        })
    };
    assert!(!shows(&h, cx));
    let before = server.requests.borrow().len();
    h.press(cx, "enter", 1);
    assert_eq!(opened_from(&h, cx, tab), None);
    assert_eq!(server.requests.borrow().len(), before);
    // Where there is room it is said, and opens then.
    resize(&h, cx, 1000., 700.);
    assert_eq!(link(&h, cx).as_deref(), Some("https://bank.test/"));
    assert!(shows(&h, cx));
    h.press(cx, "enter", 1);
    drawn(&h, cx);
    assert_eq!(
        opened_from(&h, cx, tab).as_deref(),
        Some("https://bank.test/")
    );
}

#[gpui_kit::test]
async fn a_link_that_is_pressed_without_the_pointer_is_told_first(cx: &mut TestAppContext) {
    let named = "See [the bank](https://bank.test/) or [this](https://elsewhere.test/a).";
    let (h, server, _service, tab, _part) = with_links(cx, named).await;
    let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
    // As by assistive technology: no button and no key is pressed for it.
    let press = |h: &Harness, cx: &mut TestAppContext, to: &str| {
        let (href, split) = (to.to_owned(), false);
        let clicked = DocumentFlowEvent::LinkClicked { href, split };
        view.update(cx, |_, cx| cx.emit(clicked));
        drawn(h, cx);
        label(h, cx, tab, "link-leads")
    };
    let before = server.requests.borrow().len();
    for to in ["https://bank.test/", "https://elsewhere.test/a"] {
        assert_eq!(press(&h, cx, to).as_deref(), Some(to));
    }
    assert_eq!(
        (opened_from(&h, cx, tab), server.requests.borrow().len()),
        (None, before)
    );
    press(&h, cx, "https://elsewhere.test/a");
    let opened = opened_from(&h, cx, tab);
    assert_eq!(opened.as_deref(), Some("https://elsewhere.test/a"));
    // It is not said any more once the user does something else.
    stage(&h, cx, StageMove::Focus(tab));
    press(&h, cx, "https://bank.test/");
    h.types(cx, "a");
    assert_eq!(label(&h, cx, tab, "link-leads"), None);
}

#[gpui_kit::test]
async fn who_types_reads_who_gets_what_wherever_the_pointer_lies(cx: &mut TestAppContext) {
    let named = format!(
        "See [the bank](https://bank.test/).\n\n{}",
        paragraphs(0..60)
    );
    let (h, _server, service, tab, part) = with_links(cx, &named).await;
    part.send(CHAT_END);
    h.until(cx, "its end", |w, _| !w.active().answering()).await;
    let line = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        in_square(h, cx, tab, |s, _| {
            let goes = s.find("question-goes").visible();
            (goes, s.try_find("link-leads").is_some())
        })
    };
    let at = words(&h, cx, tab, "the bank").center();
    drawn(&h, cx);
    rest_on(&h, cx, at);
    assert_eq!(line(&h, cx), (false, true));
    // The text of the page goes along with what they type now.
    field_with_focus(&h, cx);
    h.types(cx, "And now?");
    assert_eq!(line(&h, cx), (true, false));
    assert!(goes(&h, cx, tab).ends_with("the text of 1 square"));
    // The view goes to the next question, and the link from under the pointer.
    let part = service.answers(200);
    h.press(cx, "enter", 1);
    part.send(&chat(&paragraphs(60..100)));
    shows(&h, cx, tab, "number 99 ").await;
    rest_on(&h, cx, at + point(px(1.), px(0.)));
    assert_eq!(line(&h, cx), (true, false));

    // Nor is it there when the square comes back, wherever the pointer is by then.
    wheel(&h, cx, tab, -100_000.);
    let at = words(&h, cx, tab, "the bank").center();
    rest_on(&h, cx, at);
    assert_eq!(line(&h, cx), (false, true));
    stage(&h, cx, StageMove::DockToBar(tab));
    let away = h.frame(cx, |w, _| w.find("bar").bounds().center());
    rest_on(&h, cx, away);
    let (drop, ratio) = (None, None);
    stage(&h, cx, StageMove::PullToStage { tab, drop, ratio });
    assert_eq!(line(&h, cx), (true, false));
}

/// With the keyboard the same holds as with the pointer: who comes to a link reads where it leads before they
/// press Enter, whatever the service calls it, and nothing is done ahead for it.
#[gpui_kit::test]
async fn an_answer_s_link_with_the_ring_shows_its_address_and_opens_beside(
    cx: &mut TestAppContext,
) {
    let (service, net) = (Service::start(), Connects::default());
    let (server, registry) = (net.server.clone(), service.registry());
    let pages = Rc::new(net.clone());
    let with = move |w: BrowserWindow, _| w.with_services(registry, Rc::new(NoKeys));
    let h = open_made(cx, pages, RuntimeLimits::DEFAULT, |rt| rt, with);
    let part = service.answers(200);
    launch(&h, cx, "Where?", &[ProviderId::Local]);
    let tab = active(&h, cx);
    let named =
        "Go to [https://bank.test](https://elsewhere.test/a) or [the pier](https://pier.test/b).";
    part.send(&format!("{}{CHAT_END}", chat(named)));
    h.until(cx, "its end", |w, _| !w.active().answering()).await;
    let leads = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        label(h, cx, tab, "link-leads")
    };
    // From the field up into the answer: the last link comes first.
    field_with_focus(&h, cx);
    assert_eq!(leads(&h, cx), None);
    for link in ["https://pier.test/b", "https://elsewhere.test/a"] {
        h.press(cx, "shift-tab", 1);
        assert_eq!(leads(&h, cx).as_deref(), Some(link));
    }
    cx.executor().advance_clock(Duration::from_secs(10));
    cx.run_until_parked();
    assert!(net.ahead.borrow().is_empty() && server.requests.borrow().is_empty());
    // The pointer comes to another one: that is what a press would open. Enter does not open the one with
    // the ring then, which is not the one that is said. It has that said.
    let at = words(&h, cx, tab, "the pier").center();
    rest_on(&h, cx, at);
    assert_eq!(leads(&h, cx).as_deref(), Some("https://pier.test/b"));
    h.press(cx, "enter", 1);
    assert_eq!(on_screen(&h, cx), [tab]);
    assert_eq!(leads(&h, cx).as_deref(), Some("https://elsewhere.test/a"));
    // It is said of the keyboard as long as that is what the user goes on with, and of the pointer again once
    // it moves.
    h.press(cx, "shift-tab", 1);
    h.press(cx, "tab", 1);
    assert_eq!(leads(&h, cx).as_deref(), Some("https://elsewhere.test/a"));
    rest_on(&h, cx, at + point(px(1.), px(0.)));
    assert_eq!(leads(&h, cx).as_deref(), Some("https://pier.test/b"));
    let away = in_square(&h, cx, tab, |s, _| s.find("header").bounds().center());
    rest_on(&h, cx, away);
    assert_eq!(leads(&h, cx).as_deref(), Some("https://elsewhere.test/a"));

    // What a locked conversation opens is locked too, and the conversation stays where it is.
    stage(&h, cx, StageMove::ToggleLock(tab));
    server.answer_url("https://elsewhere.test/a", lines("/a", &["Elsewhere"], &[]));
    h.press(cx, "enter", 1);
    let opened = active(&h, cx);
    assert_eq!(on_screen(&h, cx), [tab, opened]);
    shows(&h, cx, opened, "Elsewhere").await;
    assert!(h.update(cx, |w, _| w.tabs().desks().is_locked(opened)));
    assert_eq!(server.requests.borrow().len(), 1);
    // The keyboard is in the other square now, and nothing says where Enter would lead here.
    assert_eq!(leads(&h, cx), None);
}

// --- What goes with a question -----------------------------------------------------------------------

/// What the chip of `square` below the conversation of `reader` says, if it has one.
pub(super) fn chip(
    h: &Harness,
    cx: &mut TestAppContext,
    reader: TabKey,
    square: TabKey,
) -> Option<String> {
    in_square(h, cx, reader, |s, _| {
        let found = s.try_find(("chip", square))?;
        Some(found.label().unwrap_or_default().to_owned())
    })
}

/// Clicks that chip, for which the row of them is scrolled where it has to be.
fn click_chip(h: &Harness, cx: &mut TestAppContext, reader: TabKey, square: TabKey) {
    in_square(h, cx, reader, |s, cx| {
        let row = s.find("chips").bounds();
        let chip = s.find(("chip", square)).bounds();
        let is_beyond = (chip.right() - row.right()).max(px(0.));
        let by = point(-is_beyond.min(chip.left() - row.left()), px(0.));
        if is_beyond > px(0.) {
            s.scroll("chips", ScrollDelta::Pixels(by), cx);
        }
    });
    drawn(h, cx);
    in_square(h, cx, reader, |s, cx| s.click(("chip", square), cx));
    drawn(h, cx);
}

/// What is said to go with the next question in `tab`, behind the name of the service.
fn goes(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> String {
    let all = label(h, cx, tab, "question-goes").expect("the line is there");
    let what = all.split_once(": ").map_or(&*all, |(_, what)| what);
    what.trim_end_matches('.').to_owned()
}

/// What the empty field of the next question in `tab` says.
fn hint(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> String {
    stage(h, cx, StageMove::Focus(tab));
    click_row(h, cx, tab, "question");
    let field = field_with_focus(h, cx);
    h.update(cx, |_, cx| {
        field.read(cx).presentation().placeholder().to_string()
    })
}

/// A page goes off the screen where the window gets narrow. The field says so in the very frame that finds that,
/// for no other has to come after it.
#[gpui_kit::test]
async fn the_field_says_what_it_asks_about_in_the_first_frame_of_another_width(
    cx: &mut TestAppContext,
) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 1400., 900.);
    document(&h, cx, &server, "/hats", &["A felt hat"]).await;
    let tab = talk(&h, cx, ProviderId::Local);
    click_row(&h, cx, tab, "question");
    let field = field_with_focus(&h, cx);
    for (width, says) in [
        (1400., "Ask Local about 1 square"),
        (500., "Ask Local"),
        (1400., "Ask Local about 1 square"),
    ] {
        // Drawn once, for that.
        cx.simulate_window_resize(h.window, size(px(width), px(900.)));
        cx.run_until_parked();
        let hint = field.read_with(cx, |field, _| {
            field.presentation().placeholder().to_string()
        });
        assert_eq!(hint, says, "{width}");
    }
}

/// The bodies of the requests that `service` got after the first `before`.
pub(super) fn sent_since(service: &Service, before: usize) -> String {
    let asked = service.asked();
    asked[before..].iter().map(|a| a.body.to_string()).collect()
}

/// Asks `question` in the field of `tab`, which `service` answers with `answer`: what it was sent.
pub(super) async fn asks(
    h: &Harness,
    cx: &mut TestAppContext,
    service: &Service,
    tab: TabKey,
    question: &str,
    answer: &str,
) -> String {
    let before = service.asked().len();
    service.says(200, &format!("{}{CHAT_END}", chat(answer)));
    stage(h, cx, StageMove::Focus(tab));
    click_row(h, cx, tab, "question");
    ask(h, cx, question);
    h.until(cx, "the answer", |w, _| {
        let tab = w.tabs().tab(tab).unwrap();
        !tab.answering() && tab.conversation().unwrap().turns().len() % 2 == 0
    })
    .await;
    assert_eq!(service.asked().len(), before + 1);
    sent_since(service, before)
}

#[gpui_kit::test]
async fn nothing_of_a_page_goes_over_the_internet_unless_its_chip_was_pressed(
    cx: &mut TestAppContext,
) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_away(cx, &server, &service);
    resize(&h, cx, 1400., 900.);
    let bank = document(&h, cx, &server, "/bank", &["Balance 4711 EUR"]).await;
    let hats = document(&h, cx, &server, "/hats", &["A felt hat"]).await;
    let tab = talk(&h, cx, ProviderId::ChatGpt);
    let off = |path: &str| Some(format!("Does not go along: {}", called(path)));
    let on = |path: &str| Some(format!("Goes along: {}", called(path)));
    assert_eq!(chip(&h, cx, tab, bank), off("/bank"));
    assert_eq!(chip(&h, cx, tab, hats), off("/hats"));
    let line = label(&h, cx, tab, "question-goes");
    let says = "Goes to ChatGPT, over the internet: your question.";
    assert_eq!(line.as_deref(), Some(says));
    assert_eq!(hint(&h, cx, tab), "Ask ChatGPT");
    // Neither with the first question nor with the second.
    for question in ["What is open?", "And now?"] {
        let sent = asks(&h, cx, &service, tab, question, "I cannot say.").await;
        assert!(sent.contains(question), "{sent}");
        for part in ["4711", "bank", "felt", "hats"] {
            assert!(!sent.contains(part), "{part}: {sent}");
        }
    }
    assert_eq!(goes(&h, cx, tab), "your question and this conversation");
    // The one whose chip is pressed does, and with the next question too.
    click_chip(&h, cx, tab, hats);
    assert_eq!(chip(&h, cx, tab, hats), on("/hats"));
    assert_eq!(chip(&h, cx, tab, bank), off("/bank"));
    let with_it = "your question, this conversation and the text of 1 square";
    for question in ["Which hat?", "And else?"] {
        assert_eq!(goes(&h, cx, tab), with_it);
        assert_eq!(hint(&h, cx, tab), "Ask ChatGPT about 1 square");
        let sent = asks(&h, cx, &service, tab, question, "The felt one.").await;
        assert!(
            sent.contains("A felt hat") && !sent.contains("4711"),
            "{sent}"
        );
    }
    // Not what the square shows after that.
    server.answer("/coats", lines("/coats", &["A long coat"], &[]));
    stage(&h, cx, StageMove::Focus(hats));
    h.update(cx, |w, cx| w.click_link("/coats", cx));
    shows(&h, cx, hats, "A long coat").await;
    assert_eq!(chip(&h, cx, tab, hats), off("/coats"));
    let sent = asks(&h, cx, &service, tab, "And now?", "Nothing.").await;
    assert!(!sent.contains("A long coat"), "{sent}");
    // It is said that the service has the other one still.
    let host = ORIGIN.trim_start_matches("http://");
    let had = format!("ChatGPT has the text of {host}/hats from before, and gets it again.");
    assert_eq!(label(&h, cx, tab, "question-had"), Some(had));
}

#[gpui_kit::test]
async fn a_lock_takes_a_page_out_that_was_picked(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_away(cx, &server, &service);
    resize(&h, cx, 1400., 900.);
    let bank = document(&h, cx, &server, "/bank", &["Balance 4711 EUR"]).await;
    let tab = talk(&h, cx, ProviderId::ChatGpt);
    let says = |what: &str| Some(format!("{what}: {}", called("/bank")));
    let lock = StageMove::ToggleLock(bank);
    let has_no_page = |sent: &str| assert!(!sent.contains("4711") && !sent.contains("bank"));
    click_chip(&h, cx, tab, bank);
    assert_eq!(chip(&h, cx, tab, bank), says("Goes along"));
    stage(&h, cx, lock.clone());
    // There is nothing to press.
    for _ in 0..2 {
        assert_eq!(chip(&h, cx, tab, bank), says("Locked"));
        click_chip(&h, cx, tab, bank);
    }
    assert_eq!(goes(&h, cx, tab), "your question");
    has_no_page(&asks(&h, cx, &service, tab, "How much?", "I cannot say.").await);
    // Nor does it go when the lock is put on after the last frame that said it would.
    stage(&h, cx, lock.clone());
    assert_eq!(chip(&h, cx, tab, bank), says("Goes along"));
    click_row(&h, cx, tab, "question");
    h.types(cx, "And now?");
    service.says(200, &format!("{}{CHAT_END}", chat("Nothing.")));
    let view = h.view.clone();
    let pressed = cx.update_window(h.window, |_, w, cx| {
        let locked = view.update(cx, |w, cx| w.apply_stage(lock.clone(), cx));
        locked.expect("a move that is made");
        w.press("enter", cx);
    });
    pressed.expect("the window is open");
    shows(&h, cx, tab, "Nothing.").await;
    has_no_page(&sent_since(&service, 1));
    assert_eq!(label(&h, cx, tab, "question-had"), None);

    // What went before the lock its service has, and that is said, with what can be done about it.
    h.until(cx, "its end", |w, _| !w.active().answering()).await;
    stage(&h, cx, lock.clone());
    let sent = asks(&h, cx, &service, tab, "How much?", "4711 EUR.").await;
    assert!(sent.contains("Balance 4711 EUR"), "{sent}");
    assert_eq!(label(&h, cx, tab, "question-had"), None, "it goes along");
    stage(&h, cx, lock);
    assert_eq!(chip(&h, cx, tab, bank), says("Locked, but ChatGPT has it"));
    let host = ORIGIN.trim_start_matches("http://");
    let had = format!("ChatGPT has the text of {host}/bank from before, and gets it again.");
    assert_eq!(label(&h, cx, tab, "question-had"), Some(had));
    click_row(&h, cx, tab, "start-another");
    let another = active(&h, cx);
    assert_ne!(another, tab);
    assert_eq!(label(&h, cx, another, "question-had"), None);
    assert_eq!(chip(&h, cx, another, bank), says("Locked"));
    has_no_page(&asks(&h, cx, &service, another, "How much?", "I cannot say.").await);
    // Of what went with a question that was stopped before a word came nobody knows.
    let lock = StageMove::ToggleLock(bank);
    stage(&h, cx, lock.clone());
    click_chip(&h, cx, another, bank);
    let _part = service.answers(200);
    ask(&h, cx, "How much?");
    click_row(&h, cx, another, "stop-answer");
    stage(&h, cx, lock);
    let says_so = says("Locked, but ChatGPT may have it");
    assert_eq!(chip(&h, cx, another, bank), says_so);
}

#[gpui_kit::test]
async fn what_is_typed_goes_over_to_another_conversation_with_the_caret_in_sight(
    cx: &mut TestAppContext,
) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_away(cx, &server, &service);
    resize(&h, cx, 1400., 900.);
    let bank = document(&h, cx, &server, "/bank", &["Balance 4711 EUR"]).await;
    let tab = talk(&h, cx, ProviderId::Local);
    asks(&h, cx, &service, tab, "How much?", "4711 EUR.").await;
    stage(&h, cx, StageMove::ToggleLock(bank));
    click_row(&h, cx, tab, "question");
    let field = field_with_focus(&h, cx);
    let typed = "What does it say about the parcel? ".repeat(20);
    h.frame(cx, |w, cx| {
        TestInput::new(handler(&field), w).commit_text(&typed, cx);
    });
    click_row(&h, cx, tab, "start-another");
    assert_ne!(active(&h, cx), tab);
    assert!(sees_the_caret(&h, cx));
}

#[gpui_kit::test]
async fn a_chip_leaves_a_square_out(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let keys = Rc::new(Later::default());
    let h = window_with(cx, &server, service.registry(), keys.clone());
    resize(&h, cx, 1400., 900.);
    let bank = document(&h, cx, &server, "/bank", &["Balance 4711 EUR"]).await;
    let hats = document(&h, cx, &server, "/hats", &["A felt hat"]).await;
    let first = talk(&h, cx, ProviderId::ChatGpt);
    let says = |h: &Harness, cx: &mut TestAppContext, tab, what: &str| {
        assert_eq!(goes(h, cx, tab), what);
    };
    // Each square beside it has one, which says what goes.
    let along = |path: &str| Some(format!("Goes along: {}", called(path)));
    assert_eq!(chip(&h, cx, first, bank), along("/bank"));
    assert_eq!(chip(&h, cx, first, hats), along("/hats"));
    assert_eq!(chip(&h, cx, first, first), None);
    let missing = "Nothing is sent while the key is missing";
    says(&h, cx, first, missing);
    assert_eq!(hint(&h, cx, first), "Ask ChatGPT about 2 squares");

    // A question that waits for a key has it. Left out since, it goes with neither that one nor another.
    ask(&h, cx, "How much?");
    says(&h, cx, first, missing);
    click_chip(&h, cx, first, bank);
    let left_out = Some(format!("Does not go along: {}", called("/bank")));
    assert_eq!(chip(&h, cx, first, bank), left_out);
    says(&h, cx, first, "Nothing goes to ChatGPT now");
    stands(&h, cx, first, Standing::KeptBack).await;
    keys.0.set(true);
    // Nor is it offered to ask that one again.
    assert_eq!(label(&h, cx, first, "reload"), None);
    h.press(cx, "secondary-r", 1);
    ask(&h, cx, "And?");
    let field = field_with_focus(&h, cx);
    assert_eq!(in_field(&h, cx, &field).0, "And?", "it was not taken");
    let refused = label(&h, cx, first, "answer-stands").unwrap();
    assert!(
        refused.ends_with("start another conversation."),
        "{refused}"
    );
    // Which is said once.
    assert_eq!(label(&h, cx, first, "question-refused"), None);
    assert!(service.asked().is_empty());

    // Another one is told of neither the square nor what waited. What is typed goes over to it, with the
    // caret behind it.
    click_row(&h, cx, first, "start-another");
    let second = active(&h, cx);
    h.types(cx, " Then?");
    let field_of_second = field_with_focus(&h, cx);
    assert_ne!(field_of_second, field);
    assert_eq!(in_field(&h, cx, &field_of_second).0, "And? Then?");
    assert_eq!(in_field(&h, cx, &field).0, "");
    h.press(cx, "secondary-a", 1);
    h.press(cx, "backspace", 1);
    assert!(h.update(cx, |w, _| conversation(w, second).turns().is_empty()));
    assert_eq!(chip(&h, cx, second, bank), left_out);
    let of_first = Some("Does not go along: ChatGPT: How much?".to_owned());
    assert_eq!(chip(&h, cx, second, first), of_first);
    says(&h, cx, second, "your question and the text of 1 square");
    let sent = asks(&h, cx, &service, second, "What is open?", "A hat.").await;
    assert!(
        sent.contains("A felt hat") && !sent.contains("4711"),
        "{sent}"
    );
    assert!(!sent.contains("How much"), "{sent}");

    // Taken in again it stays out with the square it was told of, and there is nothing to click.
    click_chip(&h, cx, second, first);
    let with_it = "Does not go along, for it was told of a page that does not: ChatGPT: How much?";
    for _ in 0..2 {
        assert_eq!(chip(&h, cx, second, first).as_deref(), Some(with_it));
        click_chip(&h, cx, second, first);
    }
    let sent = asks(&h, cx, &service, second, "And now?", "Still a hat.").await;
    assert!(
        !sent.contains("4711") && !sent.contains("How much"),
        "{sent}"
    );
    // So it is once the square is closed.
    stage(&h, cx, StageMove::Close(bank));
    assert_eq!(chip(&h, cx, second, first).as_deref(), Some(with_it));
    says(
        &h,
        cx,
        second,
        "your question, this conversation and the text of 1 square",
    );
    let sent = asks(&h, cx, &service, second, "And then?", "Still.").await;
    assert!(
        !sent.contains("4711") && !sent.contains("How much"),
        "{sent}"
    );
}

#[gpui_kit::test]
async fn a_square_that_is_taken_in_again_goes(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let keys = Rc::new(Later::default());
    let h = window_with(cx, &server, service.registry(), keys.clone());
    let bank = document(&h, cx, &server, "/bank", &["Balance 4711 EUR"]).await;
    let first = talk(&h, cx, ProviderId::ChatGpt);
    ask(&h, cx, "How much?");
    click_chip(&h, cx, first, bank);
    ask(&h, cx, "And?");
    stands(&h, cx, first, Standing::KeptBack).await;
    assert!(label(&h, cx, first, "start-another").is_some());
    // By the keyboard, as any button of the browser's.
    tab_to(&h, cx, first, ("chip", bank));
    h.press(cx, "enter", 1);
    let missing = Standing::NoKey(NoKey::NotSet("OPENAI_API_KEY"));
    stands(&h, cx, first, missing).await;
    assert_eq!(label(&h, cx, first, "question-refused"), None);
    assert_eq!(label(&h, cx, first, "start-another"), None);
    assert_eq!(
        goes(&h, cx, first),
        "Nothing is sent while the key is missing"
    );
    keys.0.set(true);
    let part = service.answers(200);
    click_row(&h, cx, first, "question");
    ask(&h, cx, "How much is it?");
    part.send(&chat("4711 EUR."));
    shows(&h, cx, first, "4711 EUR.").await;
    assert!(sent_since(&service, 0).contains("Balance 4711 EUR"));
    part.send(CHAT_END);
    h.until(cx, "its end", |w, _| !w.active().answering()).await;
    assert_eq!(
        goes(&h, cx, first),
        "your question, this conversation and the text of 1 square"
    );
}

#[gpui_kit::test]
async fn a_square_with_nothing_to_read_says_so(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let empty = document(&h, cx, &server, "/empty", &[" "]).await;
    stage(&h, cx, StageMove::Open { beside: None });
    let blank = active(&h, cx);
    let tab = talk_in_another(&h, cx, ProviderId::Local);
    let nothing = |of: &str| Some(format!("No text to go along: {of}"));
    assert_eq!(chip(&h, cx, tab, blank), nothing("New tab"));
    // Of this one it is not known until it was read.
    let of_page = called("/empty");
    assert_eq!(
        chip(&h, cx, tab, empty),
        Some(format!("Goes along: {of_page}"))
    );
    assert_eq!(goes(&h, cx, tab), "your question and the text of 1 square");
    asks(&h, cx, &service, tab, "What is open?", "Nothing.").await;
    assert_eq!(chip(&h, cx, tab, empty), nothing(&of_page));
    assert_eq!(goes(&h, cx, tab), "your question and this conversation");
    assert_eq!(hint(&h, cx, tab), "Ask Local");
    // Until it shows something else, or is asked for again.
    server.answer("/hats", lines("/hats", &["A felt hat"], &[]));
    h.update(cx, |w, cx| {
        let view = w.document_of(empty).cloned().unwrap();
        view.update(cx, |_, cx| {
            let href = "/hats".to_owned();
            cx.emit(DocumentFlowEvent::LinkClicked { href, split: false });
        });
    });
    shows(&h, cx, empty, "A felt hat").await;
    let of_page = called("/hats");
    assert_eq!(
        chip(&h, cx, tab, empty),
        Some(format!("Goes along: {of_page}"))
    );
    let sent = asks(&h, cx, &service, tab, "And now?", "A hat.").await;
    assert!(sent.contains("A felt hat"), "{sent}");
}

/// What a chip calls the page at `path` that has no title of its own.
fn called(path: &str) -> String {
    let host = ORIGIN.trim_start_matches("http://");
    format!("{}, {host}", path.trim_start_matches('/'))
}

/// A page can call itself anything, and two can say the same. The chips of both say whose they are and which is
/// which, however narrow the conversation is.
#[gpui_kit::test]
async fn a_chip_says_which_page_it_is(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 1400., 900.);
    let long = "Orders of a shop that has a very long name, of this year and of the year before";
    let mut pages = Vec::new();
    for (path, title) in [
        ("/orders/20260001", long),
        ("/orders/20260002", long),
        ("/x", "42 · bank.test"),
    ] {
        let page = Document::new()
            .title(title)
            .block(DocBlock::text("A felt hat"));
        let page = scripted::data_page(path, &rweb::data::PageData::Document(page));
        server.answer(path, scripted::Answer::frames(&page));
        pages.push(match pages.is_empty() {
            true => {
                go(&h, cx, path);
                h.ready(cx).await;
                active(&h, cx)
            }
            false => beside(&h, cx, path).await,
        });
    }
    let tab = talk(&h, cx, ProviderId::ChatGpt);
    let host = ORIGIN.trim_start_matches("http://");
    for width in [1400., 900., 440.] {
        resize(&h, cx, width, 900.);
        let names = [
            format!("{long} /20260001"),
            format!("{long} /20260002"),
            "42 · bank.test".to_owned(),
        ];
        for (page, name) in pages.iter().zip(names) {
            let says = Some(format!("Goes along: {name}, {host}"));
            if !h.update(cx, |w, _| w.tabs().desks().is_on_screen(*page)) {
                continue;
            }
            assert_eq!(chip(&h, cx, tab, *page), says, "{width}");
            let (all, title, of) = in_square(&h, cx, tab, |s, _| {
                let all = s.find(("chip", *page)).bounds();
                let chip = s.within(("chip", *page));
                let title = chip.find("chip-title").bounds();
                (all, title, chip.find("chip-host").bounds())
            });
            assert!(title.size.width > px(30.), "{width}: {title:?}");
            assert!(of.size.width > px(40.), "{width}: {of:?}");
            assert!(of.right() <= all.right(), "{width}: {of:?} in {all:?}");
        }
    }
}

/// Two titles that begin alike look the same where there is little room. What tells them apart is in sight, and
/// the row fades at an end that hides a chip.
#[gpui_kit::test]
async fn chips_that_begin_alike_are_told_apart_where_they_are_narrow(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 760., 700.);
    let mut pages = Vec::new();
    for (path, title) in [
        ("/may/7", "Orders of May 2026"),
        ("/june/12345678", "Orders of June 2026"),
    ] {
        let page = Document::new()
            .title(title)
            .block(DocBlock::text("A felt hat"));
        let page = scripted::data_page(path, &rweb::data::PageData::Document(page));
        server.answer(path, scripted::Answer::frames(&page));
        pages.push(match pages.is_empty() {
            true => {
                go(&h, cx, path);
                h.ready(cx).await;
                active(&h, cx)
            }
            false => beside(&h, cx, path).await,
        });
    }
    let tab = talk(&h, cx, ProviderId::ChatGpt);
    // Which ends of the row something is painted over in more than one colour.
    let fades = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.frame(cx, |w, _| {
            let row = super::bar::tile(w.within(("square", tab)).find("chips").bounds());
            let scale = w.scale_factor();
            let quads = w.painted_quads().into_iter();
            let at = quads
                .filter(|q| q.background.as_solid().is_none())
                .map(|q| super::bar::tile(q.bounds.map(|v| px(v.0 / scale))))
                .filter(|at| at.h == row.h && at.y == row.y);
            let at: Vec<_> = at.map(|at| (at.x == row.x, at.x > row.x)).collect();
            (at.iter().any(|at| at.0), at.iter().any(|at| at.1))
        })
    };
    let shown = |h: &Harness, cx: &mut TestAppContext, page: TabKey| {
        in_square(h, cx, tab, |s, _| {
            let row = s.find("chips").bounds();
            let all = s.find(("chip", page)).bounds();
            let chip = s.within(("chip", page));
            let [apart, host] = ["chip-apart", "chip-host"].map(|id| chip.find(id).bounds());
            assert!(host.size.width > px(40.), "{host:?}");
            assert!(host.right() <= all.right(), "{host:?} in {all:?}");
            let label = chip.find("chip-apart").label().map(str::to_owned);
            let is_seen = apart.left() >= row.left() && apart.right() <= row.right();
            (label.unwrap_or_default(), is_seen)
        })
    };
    assert_eq!(shown(&h, cx, pages[0]), ("/7".to_owned(), true));
    assert_eq!(shown(&h, cx, pages[1]).0, "/12345678");
    assert_eq!(fades(&h, cx), (false, true));
    // Out of sight is first only what is empty of the first one.
    for (by, hides) in [(-9., (false, true)), (-1000., (true, false))] {
        in_square(&h, cx, tab, |s, cx| {
            let by = point(px(by), px(0.));
            s.scroll("chips", ScrollDelta::Pixels(by), cx);
        });
        assert_eq!(fades(&h, cx), hides, "{by}");
    }
    assert_eq!(shown(&h, cx, pages[1]), ("/12345678".to_owned(), true));
    resize(&h, cx, 1600., 900.);
    assert_eq!(fades(&h, cx), (false, false), "all of it is there");
}

/// Opens an empty conversation with `service` in a square of its own, also beside a blank one.
fn talk_in_another(h: &Harness, cx: &mut TestAppContext, service: ProviderId) -> TabKey {
    let about = Some(active(h, cx));
    let opened = h.update(cx, |w, cx| w.open_ai_beside(about, service, cx));
    opened.expect("it opens");
    drawn(h, cx);
    active(h, cx)
}

#[gpui_kit::test]
async fn who_gets_what_is_said_however_low_the_square_is(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    document(&h, cx, &server, "/bank", &["Balance 4711 EUR"]).await;
    // How it stands takes a row too.
    let (tab, _part) = answered(&h, cx, &service, "Hello?", "Yes?").await;
    click_row(&h, cx, tab, "stop-answer");
    // Which of the two lines on it is there, and whether the field is.
    let said = |h: &Harness, cx: &mut TestAppContext| {
        in_square(h, cx, tab, |s, _| {
            let whole = s.find("question-goes");
            let short = s.try_find("question-goes-in-short");
            let short = short.filter(|short| short.visible());
            let square = s.find("footer").bounds();
            if let Some(short) = &short {
                let (short, field) = (short.bounds(), s.find("question").bounds());
                assert!(square.contains(&short.origin) && short.bottom() <= square.bottom());
                assert!(!short.intersects(&field) && field.size.width > px(40.));
            }
            let says = short.and_then(|short| short.label().map(str::to_owned));
            (whole.visible(), says)
        })
    };
    let mut in_short = Vec::new();
    for ratio in [0.18, 0.5, 0.72] {
        stage(
            &h,
            cx,
            StageMove::Resize {
                path: vec![],
                ratio,
            },
        );
        for height in (120..=420).rev().step_by(12) {
            resize(&h, cx, 1000., height as f32);
            let short = Some("to Local, with 1 square".to_owned());
            match said(&h, cx) {
                (true, None) => {}
                (false, says) if says == short => in_short.push((ratio, height)),
                other => panic!("{ratio} {height}: {other:?}"),
            }
        }
    }
    let (highest, lowest) = (in_short.first(), in_short.last());
    assert_eq!(lowest, Some(&(0.72, 120)));
    resize(&h, cx, 1000., highest.unwrap().1 as f32);
    // It is there while something is typed, and is what goes.
    click_row(&h, cx, tab, "question");
    h.types(cx, "How are you?");
    assert!(said(&h, cx).1.is_some());
    h.press(cx, "secondary-a", 1);
    let sent = asks(&h, cx, &service, tab, "How are you?", "Well.").await;
    assert!(sent.contains("4711"), "{sent}");
    // With nothing that goes there is nothing to say.
    let page = on_screen(&h, cx)[0];
    stage(&h, cx, StageMove::ToggleLock(page));
    assert_eq!(said(&h, cx), (false, Some("to Local".to_owned())));
}

#[gpui_kit::test]
async fn the_field_of_a_question_can_be_reached_in_the_smallest_square(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let long = format!("/{}", "a-long-way-to-go/".repeat(12));
    let tab = active(&h, cx);
    launch(&h, cx, &"What is open? ".repeat(20), &[ProviderId::Claude]);
    let mut pages = Vec::new();
    for path in [&*long, "/hats", "/coats"] {
        pages.push(document(&h, cx, &server, path, &["Something"]).await);
    }
    // The chips are over the field, all in one row.
    let chips = |h: &Harness, cx: &mut TestAppContext| {
        in_square(h, cx, tab, |s, _| {
            let row = s.find("chips").bounds();
            let chips = pages.iter().map(|page| s.find(("chip", *page)).bounds());
            (row, chips.collect::<Vec<_>>())
        })
    };
    let (row, all) = chips(&h, cx);
    let field = in_square(&h, cx, tab, |s, _| s.find("question").bounds());
    assert!(row.bottom() <= field.top(), "{row:?} {field:?}");
    for chip in &all {
        assert_eq!((chip.top(), chip.bottom()), (row.top(), row.bottom()));
        assert!(chip.right() <= row.right() && chip.size.width <= px(260.));
    }
    // The last one is off, so that the keyboard can be told from what goes by its border.
    click_chip(&h, cx, tab, pages[2]);

    stage(&h, cx, StageMove::ResetBalancedGrid);
    for (path, ratio) in [(vec![], 0.18), (vec![false], 0.18)] {
        stage(&h, cx, StageMove::Resize { path, ratio });
    }
    let places = |h: &Harness, cx: &mut TestAppContext| {
        let square = h.frame(cx, |w, _| w.find(("square", tab)).bounds());
        let field = in_square(h, cx, tab, |s, _| s.find("question").bounds());
        (square, field)
    };
    for height in [1400., 700., 500.] {
        resize(&h, cx, 1000., height);
        let (square, field) = places(&h, cx);
        assert!(square.size.width < px(200.), "{square:?}");
        let inside = field.bottom() <= square.bottom() && field.right() <= square.right();
        assert!(inside, "{field:?} in {square:?}");
        assert!(
            field.size.height >= px(30.) && field.size.width > px(20.),
            "{field:?}"
        );
        // What is over it has room for a line, or none at all. The strip has no button here, and is the first
        // to go.
        in_square(&h, cx, tab, |s, _| {
            let [strip, chips] = ["standing", "chips"].map(|id| s.find(id));
            let is_whole = |least| move |high: Pixels| high == px(0.) || high >= px(least);
            let line = s.find("question-goes");
            assert_eq!(line.visible(), height > 700., "{line:?}");
            assert!(is_whole(32.)(strip.bounds().size.height), "{strip:?}");
            assert_eq!(chips.visible(), height > 500., "{chips:?}");
            assert!(chips.visible() || strip.bounds().size.height == px(0.));
        });
        // It can be used there.
        click_row(&h, cx, tab, "question");
        h.types(cx, "a");
        let typed = field_with_focus(&h, cx);
        assert_eq!(in_field(&h, cx, &typed).0, "a");
        h.press(cx, "backspace", 1);
    }
    // The chips that have no room there are reached with the wheel, and with the keyboard.
    resize(&h, cx, 1000., 700.);
    let last = pages[2];
    let in_sight = |h: &Harness, cx: &mut TestAppContext| {
        let (row, all) = chips(h, cx);
        let (square, _) = places(h, cx);
        assert!(row.bottom() <= square.bottom(), "{row:?} {square:?}");
        let is_whole = all[2].size.height == px(24.);
        is_whole && all[2].left() >= row.left() && all[2].right() <= row.right()
    };
    assert!(!in_sight(&h, cx));
    let by = ScrollDelta::Pixels(point(px(0.), px(-900.)));
    in_square(&h, cx, tab, |s, cx| s.scroll("chips", by, cx));
    assert!(in_sight(&h, cx));
    in_square(&h, cx, tab, |s, cx| {
        s.scroll("chips", ScrollDelta::Pixels(point(px(0.), px(900.))), cx)
    });
    assert!(!in_sight(&h, cx));
    tab_to(&h, cx, tab, ("chip", last));
    assert!(in_sight(&h, cx));
}

// --- A selected passage ------------------------------------------------------------------------------

/// Moves the pointer to `to` with the left button held.
fn drag_to(h: &Harness, cx: &mut TestAppContext, to: Point<Pixels>) {
    h.frame(cx, |w, cx| {
        let event = MouseMoveEvent {
            position: to,
            pressed_button: Some(MouseButton::Left),
            ..Default::default()
        };
        w.dispatch_event(event.to_platform_input(), cx);
    });
    drawn(h, cx);
}

/// Selects `what` in the document of `tab` with the pointer, from its first letter to its last.
pub(super) fn select(h: &Harness, cx: &mut TestAppContext, tab: TabKey, what: &str) {
    let at = words(h, cx, tab, what);
    let y = at.center().y;
    mouse(h, cx, point(at.left() + px(1.), y), MouseButton::Left, true);
    let end = point(at.right() - px(1.), y);
    drag_to(h, cx, end);
    mouse(h, cx, end, MouseButton::Left, false);
    drawn(h, cx);
    assert_eq!(selected(h, cx, tab), what, "{at:?}");
}

pub(super) fn selected(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> String {
    let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
    view.read_with(cx, |d, _| d.selected_text())
}

/// What is offered for the selection in `tab`: what the buttons say, or the line in their place.
pub(super) fn offered(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Vec<String> {
    in_square(h, cx, tab, |s, _| {
        let Some(row) = s.try_find("offer").filter(|row| row.visible()) else {
            return Vec::new();
        };
        let buttons = ["offer-ask", "offer-search"].map(|id| s.try_find(id));
        let all = [Some(row)].into_iter().chain(buttons).flatten();
        all.filter_map(|e| Some(e.label()?.to_owned())).collect()
    })
}

const BOTH: [&str; 2] = ["Ask Local…", "Search"];

/// The passage that waits over the field of `tab`: what its chip says.
pub(super) fn waits(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Option<String> {
    label(h, cx, tab, "chip-passage")
}

/// What the chip of a passage from `path` says that goes along.
fn passage(path: &str, text: &str) -> Option<String> {
    let host = ORIGIN.trim_start_matches("http://");
    Some(format!(
        "The passage you selected. Press to take it out. From {host}{path}: “{text}”"
    ))
}

/// The commands about a selection that are offered now.
fn commands_offered(h: &Harness, cx: &mut TestAppContext) -> [bool; 2] {
    ["Ask About the Selection…", "Search for the Selection"].map(|title| offered_now(h, cx, title))
}

/// Whether the command `title` would do now what it is called.
fn offered_now(h: &Harness, cx: &mut TestAppContext, title: &str) -> bool {
    let offered = super::commands::offered(h, cx);
    offered.iter().any(|command| command.title == title)
}

#[gpui_kit::test]
async fn a_selection_is_asked_about_beside_its_page(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let says = [
        "What is above it.",
        "A felt hat keeps the rain out, a straw hat the sun.",
        "What nobody asked about.",
    ];
    let page = document(&h, cx, &server, "/hats", &says).await;
    assert_eq!(offered(&h, cx, page), [""; 0]);

    // Not while the pointer selects, and then beside what is selected and not over it.
    let hat = words(&h, cx, page, "A felt hat");
    let [from, to] = [hat.left() + px(1.), hat.right() - px(1.)];
    mouse(&h, cx, point(from, hat.center().y), MouseButton::Left, true);
    drag_to(&h, cx, point(to, hat.center().y));
    assert_eq!(selected(&h, cx, page), "A felt hat");
    assert_eq!(offered(&h, cx, page), [""; 0]);
    mouse(&h, cx, point(to, hat.center().y), MouseButton::Left, false);
    assert_eq!(offered(&h, cx, page), BOTH);
    let (row, area, button) = in_square(&h, cx, page, |s, _| {
        let [row, area, button] = ["offer", "page", "offer-ask"].map(|id| s.find(id).bounds());
        (row, area, button)
    });
    assert!(
        row.bottom() < hat.top() && row.top() > area.top(),
        "{row:?} {hat:?}"
    );
    assert!((row.left() - hat.left()).abs() < px(1.), "{row:?} {hat:?}");
    // A press on it that is on no button is none on the text.
    let line = point(button.right() + px(0.5), row.center().y);
    press_at(&h, cx, line);
    assert_eq!(selected(&h, cx, page), "A felt hat");
    assert_eq!(offered(&h, cx, page), BOTH);
    assert!(service.asked().is_empty());

    // It waits in a new conversation, where the user goes on, and nobody is asked anything.
    click_row(&h, cx, page, "offer-ask");
    let one = active(&h, cx);
    assert_eq!(on_screen(&h, cx), [page, one]);
    assert_eq!(waits(&h, cx, one), passage("/hats", "A felt hat"));
    let with_it = "your question, the passage you selected and the text of 1 square";
    assert_eq!(goes(&h, cx, one), with_it);
    let field = field_with_focus(&h, cx);
    let hint = h.update(cx, |_, cx| {
        field.read(cx).presentation().placeholder().to_string()
    });
    assert_eq!(hint, "Explain this passage");
    assert!(!h.update(cx, |w, _| w.has_asked()));
    assert!(h.update(cx, |w, _| conversation(w, one).turns().is_empty()));
    // The buttons went with that, and come with the next selection.
    assert_eq!(selected(&h, cx, page), "A felt hat");
    assert_eq!(offered(&h, cx, page), [""; 0]);
    // Enter in the empty field asks what it says.
    let first = service.answers(200);
    h.press(cx, "enter", 1);
    first.send(&chat("It is made of wool."));
    shows(&h, cx, one, "It is made of wool.").await;
    assert!(said(&h, cx, one).starts_with("Explain this passage\nA felt hat\n"));
    let sent = sent_since(&service, 0);
    assert!(
        sent.contains("A felt hat") && sent.contains("/hats"),
        "{sent}"
    );
    assert_eq!(waits(&h, cx, one), None);
    h.types(cx, "Why?");
    assert_eq!(in_field(&h, cx, &field).0, "Why?");

    // While that one answers, another takes the next, and is asked in the user's words.
    select(&h, cx, page, "a straw hat");
    assert_eq!(offered(&h, cx, page), BOTH);
    click_row(&h, cx, page, "offer-ask");
    let two = active(&h, cx);
    assert!(![page, one].contains(&two));
    assert_eq!(waits(&h, cx, two), passage("/hats", "a straw hat"));
    let second = service.answers(200);
    ask(&h, cx, "Of what?");
    second.send(&format!("{}{CHAT_END}", chat("It is made of straw.")));
    shows(&h, cx, two, "It is made of straw.").await;
    assert!(said(&h, cx, two).starts_with("Of what?\na straw hat\n"));
    assert!(answering(&h, cx, one));
    first.send(CHAT_END);
    h.until(cx, "its end", |w, _| {
        [one, two]
            .iter()
            .all(|tab| !w.tabs().tab(*tab).unwrap().answering())
    })
    .await;
    // Then the first that is there takes it, and becomes the active one, also when the user was somewhere
    // else in it.
    let first_there = h.update(cx, |w, _| {
        let registry = service.registry();
        w.tabs().ask_place(page, &registry).unwrap().0.unwrap()
    });
    click_row(&h, cx, first_there, "page");
    select(&h, cx, page, "the rain");
    let before = service.asked().len();
    click_row(&h, cx, page, "offer-ask");
    assert_eq!((on_screen(&h, cx).len(), active(&h, cx)), (3, first_there));
    assert_eq!(waits(&h, cx, first_there), passage("/hats", "the rain"));
    assert_eq!(service.asked().len(), before);
    service.says(200, &format!("{}{CHAT_END}", chat("Water.")));
    // What was typed there before is asked about it.
    h.press(cx, "enter", 1);
    shows(&h, cx, first_there, "Water.").await;
    assert!(sent_since(&service, before).contains("the rain"));

    // What an answer says is asked of another conversation.
    let other = if first_there == one { two } else { one };
    select(&h, cx, first_there, "Water");
    click_row(&h, cx, first_there, "offer-ask");
    assert_eq!(active(&h, cx), other);
    // Another selection takes its place, and it can be taken out.
    let chip = waits(&h, cx, other).unwrap();
    assert!(chip.ends_with(": “Water”"), "{chip}");
    select(&h, cx, page, "the sun");
    click_row(&h, cx, page, "offer-ask");
    let on = [one, two].map(|tab| waits(&h, cx, tab));
    assert!(on.contains(&passage("/hats", "the sun")), "{on:?}");
    for tab in [one, two] {
        if waits(&h, cx, tab).is_some() {
            click_row(&h, cx, tab, "chip-passage");
        }
        assert_eq!(waits(&h, cx, tab), None);
    }
    let before = service.asked().len();

    // Or it is looked for, in a square of its own.
    select(&h, cx, page, "the sun");
    let results = "/find?q=the%20sun";
    server.answer_url(
        &format!("{}{results}", service.origin),
        lines(results, &["Where it rises"], &[]),
    );
    click_row(&h, cx, page, "offer-search");
    let search = active(&h, cx);
    assert!(![page, one, two].contains(&search));
    shows(&h, cx, search, "Where it rises").await;
    assert_eq!(service.asked().len(), before);
}

/// Presses the left button at `at` and lets it go, on what the last frame drew: without another one since
/// `meanwhile` was done.
fn press_after(
    h: &Harness,
    cx: &mut TestAppContext,
    at: Point<Pixels>,
    meanwhile: impl FnOnce(&mut BrowserWindow, &mut Context<BrowserWindow>),
) {
    let view = h.view.clone();
    // All in one turn: a frame is drawn between two.
    let pressed = cx.update_window(h.window, |_, w, cx| {
        view.update(cx, meanwhile);
        let down = MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            click_count: 1,
            ..Default::default()
        };
        w.dispatch_event(down.to_platform_input(), cx);
        let up = MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            click_count: 1,
            ..Default::default()
        };
        w.dispatch_event(up.to_platform_input(), cx);
    });
    pressed.expect("the window is open");
    drawn(h, cx);
}

#[gpui_kit::test]
async fn a_passage_waits_until_the_user_asks(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_away(cx, &server, &service);
    resize(&h, cx, 1400., 900.);
    let says = ["Above.", "A felt hat keeps the rain out.", "It costs 4711."];
    let page = document(&h, cx, &server, "/hats", &says).await;
    let tab = talk(&h, cx, ProviderId::ChatGpt);
    select(&h, cx, page, "A felt hat");
    assert_eq!(offered(&h, cx, page), ["Ask ChatGPT…", "Search"]);
    click_row(&h, cx, page, "offer-ask");
    // It goes over the internet, and the page of it does not.
    let that = passage("/hats", "A felt hat");
    let line = "your question and the passage you selected";
    let is_there = |h: &Harness, cx: &mut TestAppContext| {
        assert_eq!(active(h, cx), tab);
        assert_eq!(waits(h, cx, tab), that);
        assert_eq!(goes(h, cx, tab), line);
        assert!(chip(h, cx, tab, page).unwrap().starts_with("Does not go"));
        assert!(!h.update(cx, |w, _| w.has_asked()));
    };
    is_there(&h, cx);
    // It is there with what is half typed when the square was in the bar, and behind another desk.
    let field = field_with_focus(&h, cx);
    h.types(cx, "Is that s");
    let pull = StageMove::PullToStage {
        tab,
        drop: None,
        ratio: None,
    };
    for (away, back) in [
        (StageMove::DockToBar(tab), pull),
        (StageMove::SwitchDesk(1), StageMove::SwitchDesk(0)),
    ] {
        stage(&h, cx, away);
        stage(&h, cx, back);
        is_there(&h, cx);
        assert_eq!(in_field(&h, cx, &field).0, "Is that s");
    }
    click_row(&h, cx, tab, "question");
    let sent = asks(&h, cx, &service, tab, "o?", "Yes.").await;
    for part in ["Is that so?", "A felt hat", "/hats"] {
        assert!(sent.contains(part), "{part}: {sent}");
    }
    assert!(!sent.contains("rain") && !sent.contains("4711"), "{sent}");
    // It went with that one question.
    assert_eq!(waits(&h, cx, tab), None);
    assert_eq!(goes(&h, cx, tab), "your question and this conversation");
    let before = service.asked().len();
    click_row(&h, cx, tab, "question");
    h.press(cx, "enter", 1);
    assert_eq!(service.asked().len(), before, "there is nothing to ask");

    // A lock that is put on before Enter keeps it back, and with it what the empty field asks.
    select(&h, cx, page, "keeps the rain out");
    click_row(&h, cx, page, "offer-ask");
    assert_eq!(hint(&h, cx, tab), "Explain this passage");
    stage(&h, cx, StageMove::ToggleLock(page));
    let locked = waits(&h, cx, tab).unwrap();
    assert!(
        locked.starts_with("The passage you selected, locked."),
        "{locked}"
    );
    assert_eq!(hint(&h, cx, tab), "Ask ChatGPT");
    assert_eq!(goes(&h, cx, tab), "your question and this conversation");
    h.press(cx, "enter", 1);
    assert_eq!(service.asked().len(), before);
    let sent = asks(&h, cx, &service, tab, "What does it do?", "I cannot say.").await;
    assert_eq!(sent.matches("/hats").count(), 2, "what it had: {sent}");
    assert!(!sent.contains("rain"), "{sent}");
    // It can be taken out all the same, and goes nowhere then.
    click_row(&h, cx, tab, "chip-passage");
    assert_eq!(waits(&h, cx, tab), None);
    stage(&h, cx, StageMove::ToggleLock(page));
    let sent = asks(&h, cx, &service, tab, "And now?", "I cannot say.").await;
    assert!(!sent.contains("rain"), "{sent}");
}

#[gpui_kit::test]
async fn a_passage_goes_though_the_chip_of_its_page_is_off(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    // On this computer, where the page goes unless it is left out.
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    resize(&h, cx, 1400., 900.);
    let says = ["Above.", "A felt hat keeps the rain out.", "It costs 4711."];
    let page = document(&h, cx, &server, "/hats", &says).await;
    let tab = talk(&h, cx, ProviderId::Local);
    click_chip(&h, cx, tab, page);
    assert!(chip(&h, cx, tab, page).unwrap().starts_with("Does not go"));
    let waits_and_goes = |h: &Harness, cx: &mut TestAppContext, quote: &str| {
        assert_eq!(active(h, cx), tab);
        assert_eq!(waits(h, cx, tab), passage("/hats", quote));
        assert_eq!(hint(h, cx, tab), "Explain this passage");
        assert!(goes(h, cx, tab).ends_with(" and the passage you selected"));
    };
    // By the button at the selection, and by the command.
    select(&h, cx, page, "A felt hat");
    assert_eq!(offered(&h, cx, page), ["Ask Local…", "Search"]);
    click_row(&h, cx, page, "offer-ask");
    waits_and_goes(&h, cx, "A felt hat");
    select(&h, cx, page, "keeps the rain out");
    assert_eq!(commands_offered(&h, cx), [true, true]);
    act(&h, cx, Box::new(AskSelection));
    waits_and_goes(&h, cx, "keeps the rain out");
    // Its question fails, and goes with it when it is asked again.
    service.says(503, "{}");
    h.press(cx, "enter", 1);
    stands(&h, cx, tab, Standing::Busy).await;
    service.says(200, &format!("{}{CHAT_END}", chat("It is a hat.")));
    h.press(cx, "secondary-r", 1);
    shows(&h, cx, tab, "It is a hat.").await;
    for asked in service.asked() {
        let sent = asked.body.to_string();
        assert!(sent.contains("keeps the rain out"), "{sent}");
        assert!(!sent.contains("4711") && !sent.contains("felt"), "{sent}");
    }
    assert_eq!(service.asked().len(), 2);
    assert!(chip(&h, cx, tab, page).unwrap().starts_with("Does not go"));
    assert_eq!(label(&h, cx, tab, "question-had"), None);
}

#[gpui_kit::test]
async fn several_lines_about_a_passage_stop_an_answer_and_go_without_its_page(
    cx: &mut TestAppContext,
) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    resize(&h, cx, 1400., 900.);
    let says = ["A felt hat keeps the rain out.", "It costs 4711."];
    let page = document(&h, cx, &server, "/hats", &says).await;
    let (tab, _part) = answered(&h, cx, &service, "When?", "At noon").await;
    click_chip(&h, cx, tab, page);
    assert!(chip(&h, cx, tab, page).unwrap().starts_with("Does not go"));
    // While it answers a passage goes elsewhere.
    click_row(&h, cx, tab, "stop-answer");
    select(&h, cx, page, "A felt hat");
    click_row(&h, cx, page, "offer-ask");
    let part = service.answers(200);
    click_row(&h, cx, tab, "ask-again");
    part.send(&chat("At six"));
    shows(&h, cx, tab, "At six").await;
    // The empty field asks about it already, whatever goes of the page.
    let says = label(&h, cx, tab, "answer-stands").unwrap();
    let enter = "Local is answering… Enter stops this answer and asks the next question.";
    assert_eq!(says, enter);
    let field = field_with_focus(&h, cx);
    h.types(cx, "Is it warm,");
    h.press(cx, "shift-enter", 1);
    h.types(cx, "and dry?");
    let of = "The passage you selected. Press to take it out. From ";
    assert!(waits(&h, cx, tab).unwrap().starts_with(of));
    assert_eq!(service.asked().len(), 2);
    let sent = asks(&h, cx, &service, tab, "", "Both.").await;
    part.0.closed().await;
    assert!(sent.contains("Is it warm,\\nand dry?"), "{sent}");
    assert!(sent.contains("A felt hat"), "{sent}");
    assert!(!sent.contains("rain") && !sent.contains("4711"), "{sent}");
    // It went, and the field is as it was. The conversation says that no square went.
    assert_eq!(waits(&h, cx, tab), None);
    assert_eq!(in_field(&h, cx, &field).0, "");
    let there = said(&h, cx, tab);
    assert!(
        there.ends_with("Is it warm,\nand dry?\nA felt hat\nLocal\nBoth."),
        "{there}"
    );
}

#[gpui_kit::test]
async fn a_long_passage_is_cut_and_not_looked_for(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    // One that is read to see how long it is, and one of which that is known without.
    for (path, n) in [("/some", 100), ("/all", 1000)] {
        let long = "a word and ".repeat(n);
        let page = document(&h, cx, &server, path, &["Above.", &long]).await;
        let middle = in_square(&h, cx, page, |s, _| s.find("page").bounds().center());
        press_at(&h, cx, middle);
        h.press(cx, "secondary-a", 1);
        assert_eq!(commands_offered(&h, cx), [true, false], "{path}");
        act(&h, cx, Box::new(SearchSelection));
        assert_eq!(active(&h, cx), page);
        act(&h, cx, Box::new(AskSelection));
        let tab = active(&h, cx);
        assert_ne!(tab, page);
        let says = waits(&h, cx, tab).unwrap();
        let start = "The start of the passage you selected, cut. Press to take it out.";
        assert!(says.starts_with(start) && says.ends_with("…”"), "{says}");
        assert!(goes(&h, cx, tab).contains(", the start of the passage you selected"));
        let sent = asks(&h, cx, &service, tab, "", "Words.").await;
        assert!(sent.contains("Explain this passage"), "{sent}");
        for tab in [tab, page] {
            stage(&h, cx, StageMove::Close(tab));
        }
    }
}

#[gpui_kit::test]
async fn no_other_service_is_asked_than_the_button_named(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 1400., 900.);
    let page = document(&h, cx, &server, "/a", &["Above.", "A felt hat"]).await;
    // The first conversation is answering, so the button names the service of the other one.
    let first = talk(&h, cx, ProviderId::ChatGpt);
    let part = service.answers(200);
    ask(&h, cx, "When?");
    part.send(&chat("At noon"));
    shows(&h, cx, first, "At noon").await;
    let second = talk(&h, cx, ProviderId::Local);
    select(&h, cx, page, "A felt hat");
    assert_eq!(offered(&h, cx, page), BOTH);
    let at = in_square(&h, cx, page, |s, _| s.find("offer-ask").bounds().center());
    // That answer ends before the press, and no frame says so.
    press_after(&h, cx, at, |w, cx| {
        for (tab, stop) in [(first, true), (page, false)] {
            w.apply_stage(StageMove::Focus(tab), cx).expect("a square");
            if stop {
                w.stop(cx);
            }
        }
    });
    for tab in [first, second] {
        assert_eq!(waits(&h, cx, tab), None);
    }
    // Now one does, and that one has it.
    assert_eq!(offered(&h, cx, page), ["Ask ChatGPT…", "Search"]);
    click_row(&h, cx, page, "offer-ask");
    assert_eq!(waits(&h, cx, first), passage("/a", "A felt hat"));
    assert_eq!(waits(&h, cx, second), None);
}

#[gpui_kit::test]
async fn what_is_no_passage_is_not_offered(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let long = "a word and ".repeat(30);
    let page = document(&h, cx, &server, "/a", &["Above.", "Oh, a hat.", &long]).await;
    // A letter or two, and a page. The commands do nothing either.
    select(&h, cx, page, "Oh");
    assert_eq!(
        (offered(&h, cx, page), commands_offered(&h, cx)),
        (vec![], [false; 2])
    );
    act(&h, cx, Box::new(AskSelection));
    act(&h, cx, Box::new(SearchSelection));
    assert_eq!(on_screen(&h, cx), [page]);
    select(&h, cx, page, "a hat");
    assert_eq!(offered(&h, cx, page), BOTH);
    assert_eq!(commands_offered(&h, cx), [true; 2]);
    // Escape ends the selection, and the buttons go with it.
    h.press(cx, "escape", 1);
    assert_eq!(
        (offered(&h, cx, page), commands_offered(&h, cx)),
        (vec![], [false; 2])
    );
    assert!(!h.update(cx, |w, _| w.has_asked()));
    assert_eq!(notice_of(&h, cx, page), None);
}

fn notice_of(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Option<String> {
    label(h, cx, tab, "notice")
}

/// Takes the passage that waits in `tab` out with the keyboard.
fn push_passage(h: &Harness, cx: &mut TestAppContext, tab: TabKey) {
    let has_focus = |h: &Harness, cx: &mut TestAppContext| {
        in_square(h, cx, tab, |s, _| {
            s.find("chip-passage").focused() == Some(true)
        })
    };
    for _ in 0..80 {
        if has_focus(h, cx) {
            h.press(cx, "enter", 1);
            return;
        }
        h.press(cx, "tab", 1);
    }
    panic!("Tab does not come to the passage");
}

#[gpui_kit::test]
async fn a_selection_can_be_asked_about_with_the_keyboard(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let page = document(&h, cx, &server, "/a", &["A felt hat"]).await;
    let results = "/find?q=A%20felt%20hat";
    server.answer_url(
        &format!("{}{results}", service.origin),
        lines(results, &["Hats"], &[]),
    );
    // From the sheet, which has a row for each, with the selection made with a key.
    stage(&h, cx, StageMove::Focus(page));
    let middle = in_square(&h, cx, page, |s, _| s.find("page").bounds().center());
    press_at(&h, cx, middle);
    h.press(cx, "secondary-a", 1);
    assert_eq!(selected(&h, cx, page), "A felt hat");
    for (row, opens) in [
        ("command-ask-about-the-selection…", 2),
        ("command-search-for-the-selection", 3),
    ] {
        h.press(cx, "secondary-?", 1);
        h.frame(cx, |w, cx| w.click(row, cx));
        drawn(&h, cx);
        assert_eq!(on_screen(&h, cx).len(), opens);
        if opens == 2 {
            // As with the button nobody is asked before Enter, and the chip can be reached too.
            let talk = active(&h, cx);
            for _ in 0..2 {
                assert_eq!(waits(&h, cx, talk), passage("/a", "A felt hat"));
                assert!(!h.update(cx, |w, _| w.has_asked()));
                let field = field_with_focus(&h, cx);
                push_passage(&h, cx, talk);
                assert_eq!(waits(&h, cx, talk), None);
                assert_eq!(field_with_focus(&h, cx), field, "they go on there");
                stage(&h, cx, StageMove::Focus(page));
                act(&h, cx, Box::new(AskSelection));
            }
            let part = service.answers(200);
            h.press(cx, "enter", 1);
            part.send(&chat("Of wool."));
            shows(&h, cx, talk, "Of wool.").await;
            assert!(sent_since(&service, 0).contains("A felt hat"));
            stage(&h, cx, StageMove::Focus(page));
        }
    }
    let search = active(&h, cx);
    shows(&h, cx, search, "Hats").await;
}

const LOCKED: [&str; 1] = ["Locked"];

#[gpui_kit::test]
async fn a_locked_page_offers_no_ask(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    let page = document(&h, cx, &server, "/bank", &["Above.", "Balance 4711 EUR"]).await;
    let lock = StageMove::ToggleLock(page);
    select(&h, cx, page, "4711 EUR");
    assert_eq!(offered(&h, cx, page), BOTH);
    // A lock put on while they show takes them away, and taken off it gives them back.
    stage(&h, cx, lock.clone());
    assert_eq!(
        (offered(&h, cx, page), commands_offered(&h, cx)),
        (LOCKED.map(str::to_owned).to_vec(), [false; 2])
    );
    act(&h, cx, Box::new(AskSelection));
    act(&h, cx, Box::new(SearchSelection));
    click_row(&h, cx, page, "offer");
    assert_eq!(on_screen(&h, cx), [page]);
    assert_eq!(selected(&h, cx, page), "4711 EUR");
    stage(&h, cx, lock.clone());
    assert_eq!(
        (offered(&h, cx, page), commands_offered(&h, cx)),
        (BOTH.map(str::to_owned).to_vec(), [true; 2])
    );

    // One put on between the frame that shows them and the press holds: no frame says it, and nothing of
    // it goes anywhere.
    for button in ["offer-ask", "offer-search"] {
        let at = in_square(&h, cx, page, |s, _| s.find(button).bounds().center());
        press_after(&h, cx, at, |w, cx| {
            let locked = w.apply_stage(StageMove::ToggleLock(page), cx);
            locked.expect("a move that is made");
        });
        assert_eq!(offered(&h, cx, page), LOCKED, "{button}");
        assert_eq!(on_screen(&h, cx), [page], "{button}");
        assert_eq!(notice_of(&h, cx, page), None, "{button}");
        stage(&h, cx, lock.clone());
        assert_eq!(offered(&h, cx, page), BOTH);
    }

    // So it is for what a conversation says that was told of it, and for a letter as for a page.
    let part = service.answers(200);
    click_row(&h, cx, page, "offer-ask");
    let talk = active(&h, cx);
    h.press(cx, "enter", 1);
    part.send(&format!("{}{CHAT_END}", chat("It is 4711 EUR, or so.")));
    shows(&h, cx, talk, "or so.").await;
    select(&h, cx, talk, "or so");
    assert_eq!(offered(&h, cx, talk).len(), 2);
    stage(&h, cx, lock);
    assert_eq!(offered(&h, cx, talk), LOCKED);
    select(&h, cx, page, "4");
    assert_eq!(offered(&h, cx, page), LOCKED);
    assert_eq!(service.asked().len(), 1);
    assert_eq!(server.requests.borrow().len(), 1);
}

#[gpui_kit::test]
async fn the_third_press_of_a_triple_click_selects(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let says = ["Wonderful weather today", "And tomorrow it is raining"];
    let page = document(&h, cx, &server, "/a", &says).await;
    let presses = |cx: &mut TestAppContext, at: Point<Pixels>, count: usize| {
        for down in [true, false] {
            h.frame(cx, |w, cx| {
                let event = match down {
                    true => MouseDownEvent {
                        button: MouseButton::Left,
                        position: at,
                        click_count: count,
                        ..Default::default()
                    }
                    .to_platform_input(),
                    false => MouseUpEvent {
                        button: MouseButton::Left,
                        position: at,
                        click_count: count,
                        ..Default::default()
                    }
                    .to_platform_input(),
                };
                w.dispatch_event(event, cx);
            });
            drawn(&h, cx);
        }
    };
    // On a word of the first line, wherever on it: at its upper edge, in the middle and at its lower one.
    // The buttons that came with the word are not in the way of the third press.
    for (line, word) in [(says[0], "weather"), (says[1], "tomorrow")] {
        let at = words(&h, cx, page, word);
        for y in [at.top() + px(1.), at.center().y, at.bottom() - px(1.)] {
            let at = point(at.center().x, y);
            presses(cx, at, 1);
            assert_eq!(offered(&h, cx, page), [""; 0]);
            presses(cx, at, 2);
            assert_eq!(selected(&h, cx, page), word);
            let row = in_square(&h, cx, page, |s, _| s.try_find("offer").map(|e| e.bounds()));
            assert!(row.is_none_or(|row| !row.contains(&at)), "{row:?} {at:?}");
            presses(cx, at, 3);
            assert_eq!(selected(&h, cx, page), line);
            assert_eq!(offered(&h, cx, page), BOTH);
            h.press(cx, "escape", 1);
        }
    }
    assert!(!h.update(cx, |w, _| w.has_asked()));
}

#[gpui_kit::test]
async fn the_buttons_are_never_where_the_pointer_was_let_go(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let blocks = [
        DocBlock::text("Wonderful weather today"),
        DocBlock::heading(1, "And tomorrow"),
        DocBlock::text("It is raining."),
    ];
    let page = rweb::data::PageData::Document(Document::new().blocks(blocks));
    server.answer(
        "/a",
        scripted::Answer::frames(&scripted::data_page("/a", &page)),
    );
    go(&h, cx, "/a");
    h.ready(cx).await;
    let page = active(&h, cx);
    // Selected from its end, and let go in the room above the heading, where they would be.
    let at = words(&h, cx, page, "And tomorrow");
    let from = point(at.right() - px(1.), at.center().y);
    mouse(&h, cx, from, MouseButton::Left, true);
    let end = point(at.left() + px(2.), at.top() - px(10.));
    drag_to(&h, cx, end);
    mouse(&h, cx, end, MouseButton::Left, false);
    drawn(&h, cx);
    assert_eq!(selected(&h, cx, page), "And tomorrow");
    let row = in_square(&h, cx, page, |s, _| s.find("offer").bounds());
    assert!(row.top() > at.bottom(), "{row:?} {at:?}");
    // Until the button is let go somewhere else. Another button is not what selects.
    let header = in_square(&h, cx, page, |s, _| s.find("handle").bounds().center());
    click_with(&h, cx, header, MouseButton::Right, Modifiers::none());
    let same = in_square(&h, cx, page, |s, _| s.find("offer").bounds());
    assert_eq!(same, row);
    press_at(&h, cx, header);
    let row = in_square(&h, cx, page, |s, _| s.find("offer").bounds());
    assert!(row.bottom() < at.top(), "{row:?} {at:?}");
    assert!(!h.update(cx, |w, _| w.has_asked()));
}

#[gpui_kit::test]
async fn the_buttons_lie_over_nothing_that_is_selected(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let says = [
        "The first line.",
        "The second line.",
        "The third line.",
        "The fourth line.",
    ];
    let page = document(&h, cx, &server, "/a", &says).await;
    let lines = says.map(|line| words(&h, cx, page, line));
    // Pressed behind the last letter of a line, and let go before the first of another: neither of the two
    // is selected.
    for (from, to, selects) in [(0, 2, 1..3), (0, 3, 1..4), (1, 3, 2..4)] {
        for before_the_last in [false, true] {
            let start = point(lines[from].right() + px(30.), lines[from].center().y);
            let end = match before_the_last {
                true => point(lines[to].left(), lines[to].center().y),
                false => point(lines[to].right(), lines[to].center().y),
            };
            let selects = match before_the_last {
                true => selects.start..selects.end - 1,
                false => selects.clone(),
            };
            // The buttons of the one before are gone.
            h.press(cx, "escape", 1);
            mouse(&h, cx, start, MouseButton::Left, true);
            drag_to(&h, cx, end);
            mouse(&h, cx, end, MouseButton::Left, false);
            drawn(&h, cx);
            let all = selected(&h, cx, page);
            assert_eq!(all.trim(), says[selects.clone()].join("\n\n"));
            let row = in_square(&h, cx, page, |s, _| s.find("offer").bounds());
            for line in &lines[selects] {
                assert!(!row.intersects(line), "{row:?} {line:?}");
            }
        }
    }

    // So it is below the text, where the first line has no room above it.
    h.press(cx, "escape", 1);
    let start = point(lines[0].left(), lines[0].center().y);
    let end = point(lines[2].left(), lines[2].center().y);
    mouse(&h, cx, start, MouseButton::Left, true);
    drag_to(&h, cx, end);
    mouse(&h, cx, end, MouseButton::Left, false);
    drawn(&h, cx);
    assert_eq!(selected(&h, cx, page).trim(), says[..2].join("\n\n"));
    // That is where the pointer was let go, until it is somewhere else.
    assert_eq!(offered(&h, cx, page), [""; 0]);
    let header = in_square(&h, cx, page, |s, _| s.find("handle").bounds().center());
    press_at(&h, cx, header);
    let row = in_square(&h, cx, page, |s, _| s.find("offer").bounds());
    assert!(row.top() > lines[1].bottom(), "{row:?} {lines:?}");

    // Nor over a cell of a table that has more lines than the last one, where there is no room above.
    let long = "that goes on for more than a line of it ".repeat(6);
    let table = rweb::doc::TableBlock::new(["One", "Two"]).row([&*long, "So"]);
    let below = (0..60).map(|n| DocBlock::text(format!("Paragraph {n}")));
    let table = Document::new().block(DocBlock::Table(table)).blocks(below);
    let table = scripted::data_page("/table", &rweb::data::PageData::Document(table));
    server.answer("/table", scripted::Answer::frames(&table));
    go(&h, cx, "/table");
    h.ready(cx).await;
    drawn(&h, cx);
    let [from, to] = ["that goes", "So"].map(|text| words(&h, cx, page, text));
    let start = point(from.left() + px(1.), from.center().y);
    let end = point(to.right() - px(1.), to.center().y);
    mouse(&h, cx, start, MouseButton::Left, true);
    drag_to(&h, cx, end);
    mouse(&h, cx, end, MouseButton::Left, false);
    drawn(&h, cx);
    let all = selected(&h, cx, page);
    assert!(all.ends_with("So"), "{all:?} {from:?} {to:?}");
    // Scrolled until there is no room above.
    let top = in_square(&h, cx, page, |s, _| s.find("page").bounds().top());
    let by = f32::from(from.top() - top) - 10.;
    wheel(&h, cx, page, by);
    let row = in_square(&h, cx, page, |s, _| s.find("offer").bounds());
    let second_line = from.bottom() - px(by) + px(1.);
    assert!(row.top() > second_line, "{row:?} {from:?} {by}");
}

#[gpui_kit::test]
async fn the_buttons_have_room_in_a_narrow_square(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let says = ["Above.", "Still above.", "A felt hat keeps the rain out."];
    let page = document(&h, cx, &server, "/a", &says).await;
    document(&h, cx, &server, "/b", &["Another"]).await;
    let path = Vec::new();
    stage(&h, cx, StageMove::Resize { path, ratio: 0.18 });
    for locked in [false, true] {
        if locked {
            stage(&h, cx, StageMove::ToggleLock(page));
        }
        select(&h, cx, page, "rain");
        let says = offered(&h, cx, page);
        assert_eq!(says.len(), if locked { 1 } else { 2 });
        in_square(&h, cx, page, |s, _| {
            let (area, row) = (s.find("page").bounds(), s.find("offer").bounds());
            assert!(area.size.width < px(190.), "{area:?}");
            assert!(row.left() >= area.left() && row.right() <= area.right());
            for id in ["offer-ask", "offer-search"]
                .into_iter()
                .filter(|_| !locked)
            {
                let button = s.find(id);
                assert!(button.visible() && button.bounds().right() <= row.right());
            }
        });
    }
}

#[gpui_kit::test]
async fn a_selection_of_a_page_left_is_not_offered(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let page = document(&h, cx, &server, "/a", &["Above.", "A felt hat"]).await;
    select(&h, cx, page, "A felt hat");
    assert_eq!(offered(&h, cx, page), BOTH);
    // The document view still has it, but nobody sees that.
    fixture::serve(&server, "/links", "/links", CapabilityMask::EMPTY);
    h.update(cx, |w, cx| w.click_link("/links", cx));
    h.ready(cx).await;
    assert!(draws(&h, cx, page, "next"));
    assert_eq!(selected(&h, cx, page), "A felt hat");
    assert_eq!(
        (offered(&h, cx, page), commands_offered(&h, cx)),
        (vec![], [false; 2])
    );
    act(&h, cx, Box::new(AskSelection));
    act(&h, cx, Box::new(SearchSelection));
    assert_eq!(on_screen(&h, cx), [page]);
    assert!(!h.update(cx, |w, _| w.has_asked()));
}

// --- What goes nowhere -------------------------------------------------------------------------------

#[gpui_kit::test]
async fn a_locked_square_goes_nowhere(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let keys = Rc::new(Later::default());
    let h = window_with(cx, &server, service.registry(), keys.clone());
    resize(&h, cx, 1400., 900.);
    let says = ["Above.", "Balance 4711 EUR"];
    let bank = document(&h, cx, &server, "/bank-4711", &says).await;
    let hats = document(&h, cx, &server, "/hats", &["Above.", "A felt hat"]).await;
    // One conversation was told of it before, one waits with it, and one is opened later.
    let told = talk(&h, cx, ProviderId::Local);
    let sent = asks(&h, cx, &service, told, "How much?", "It is 4711 EUR.").await;
    assert!(sent.contains("Balance 4711 EUR") && sent.contains("bank-4711"));
    let waits = talk(&h, cx, ProviderId::ChatGpt);
    ask(&h, cx, "How much?");
    let missing = NoKey::NotSet("OPENAI_API_KEY");
    stands(&h, cx, waits, Standing::NoKey(missing)).await;
    keys.0.set(true);
    select(&h, cx, bank, "4711 EUR");
    let before = service.asked().len();
    let pages = server.requests.borrow().len();
    stage(&h, cx, StageMove::ToggleLock(bank));

    // Its selection, that of what an answer says of it, and the question that waited.
    assert_eq!(offered(&h, cx, bank), LOCKED);
    select(&h, cx, told, "4711 EUR");
    assert_eq!(offered(&h, cx, told), LOCKED);
    for tab in [bank, told] {
        stage(&h, cx, StageMove::Focus(tab));
        act(&h, cx, Box::new(AskSelection));
        act(&h, cx, Box::new(SearchSelection));
    }
    assert_eq!(label(&h, cx, waits, "reload"), None);
    stage(&h, cx, StageMove::Focus(waits));
    h.press(cx, "secondary-r", 1);
    click_row(&h, cx, waits, "question");
    ask(&h, cx, "And now?");
    let refused = label(&h, cx, waits, "answer-stands").unwrap();
    assert!(refused.contains("locked or left out"), "{refused}");
    assert_eq!(on_screen(&h, cx).len(), 4);
    assert_eq!(service.asked().len(), before);
    assert_eq!(server.requests.borrow().len(), pages);

    // The context of a question somewhere else: the page beside it goes, and nothing of the locked one, of
    // what was said about it, or of where it is.
    click_row(&h, cx, waits, "start-another");
    let another = active(&h, cx);
    let locked = |of: &str| Some(format!("Locked: {of}"));
    let mut left = 0;
    for (square, of) in [
        (bank, None),
        (told, Some("Local: How much?")),
        (waits, Some("ChatGPT: How much?")),
    ] {
        if !on_screen(&h, cx).contains(&square) {
            continue;
        }
        left += 1;
        let host = ORIGIN.trim_start_matches("http://");
        let of = of.map_or(format!("{host}/bank-4711"), str::to_owned);
        assert_eq!(chip(&h, cx, another, square), locked(&of));
        // There is nothing to click.
        click_chip(&h, cx, another, square);
        assert_eq!(chip(&h, cx, another, square), locked(&of));
    }
    assert!(left >= 2, "one made room for this one");
    if !on_screen(&h, cx).contains(&hats) {
        let pull = StageMove::PullToStage {
            tab: hats,
            drop: Some((waits, DropAction::Swap)),
            ratio: None,
        };
        stage(&h, cx, pull);
    }
    assert_eq!(
        goes(&h, cx, another),
        "your question and the text of 1 square"
    );
    let mut sent = asks(&h, cx, &service, another, "What is open?", "A hat.").await;
    sent += &asks(&h, cx, &service, another, "And else?", "Nothing.").await;
    assert!(sent.contains("A felt hat"), "{sent}");
    for part in ["4711", "bank", "Balance", "How much"] {
        assert!(!sent.contains(part), "{part}: {sent}");
    }
    // Nor what was locked since the frame that said it would go.
    assert_eq!(
        goes(&h, cx, another),
        "your question, this conversation and the text of 1 square"
    );
    click_row(&h, cx, another, "question");
    h.types(cx, "What is that?");
    let before = service.asked().len();
    service.says(200, &format!("{}{CHAT_END}", chat("Nothing.")));
    let view = h.view.clone();
    let pressed = cx.update_window(h.window, |_, w, cx| {
        let lock = StageMove::ToggleLock(hats);
        let locked = view.update(cx, |w, cx| w.apply_stage(lock, cx));
        locked.expect("a move that is made");
        w.press("enter", cx);
    });
    pressed.expect("the window is open");
    h.until(cx, "the request", |_, _| service.asked().len() > before)
        .await;
    let body = &service.asked()[before].body;
    let last = body["messages"].as_array().unwrap().last().unwrap()["content"].clone();
    assert_eq!(last, "What is that?");
    shows(&h, cx, another, "What is that?\nChatGPT\nNothing.").await;

    // The one that was told of it goes on with its own service, which has all of that.
    let sent = asks(&h, cx, &service, told, "And in USD?", "I cannot say.").await;
    assert!(sent.contains("And in USD?"));

    // What it says is compared with no other answer to the same question: neither here nor by a service.
    let mut others = Vec::new();
    for (id, says) in [
        (ProviderId::Local, "I do not know."),
        (ProviderId::ChatGpt, "Ask the clerk."),
    ] {
        stage(&h, cx, StageMove::Focus(told));
        others.push(answers(&h, cx, &service, id, "How much?", says).await);
        assert!(on_screen(&h, cx).contains(&told));
    }
    let says = below(&h, cx, "comparison-says");
    assert_eq!(says.as_deref(), Some("Asked the same: Local, ChatGPT"));
    click_below(&h, cx, "compare");
    assert_eq!(entries(&h, cx, "shared").len(), 1);
    let differs = [
        "Not in all answers",
        "Local: I do not know.",
        "ChatGPT: Ask the clerk.",
    ];
    assert_eq!(entries(&h, cx, "differs"), differs);
    let part = service.answers(200);
    let sent = has_compared(&h, cx, &service, &part).await;
    assert!(sent.contains("Ask the clerk."), "{sent}");
    for part in ["4711", "bank", "Balance", "USD"] {
        assert!(!sent.contains(part), "{part}: {sent}");
    }
    part.0.send(CHAT_END.into()).unwrap();
    // One of the two locked, there is nothing left to compare.
    stage(&h, cx, StageMove::ToggleLock(others[0]));
    assert_eq!(state(&h, cx), ConsensusState::Hidden);
}

#[gpui_kit::test]
async fn what_an_address_asks_for_goes_to_no_service(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    let says = ["Above.", "A felt hat costs 12"];
    let article = document(&h, cx, &server, "/article?token=T0KEN", &says).await;
    // Nor does its chip say it.
    let first = talk(&h, cx, ProviderId::Local);
    let says = Some(format!("Goes along: {}", called("/article")));
    assert_eq!(chip(&h, cx, first, article), says);
    // In a question with what is on screen, one about a selection of it, one that waited, and a search.
    asks(
        &h,
        cx,
        &service,
        first,
        "What does it cost?",
        "It costs 12.",
    )
    .await;
    select(&h, cx, article, "A felt hat");
    service.says(200, &format!("{}{CHAT_END}", chat("Of wool.")));
    click_row(&h, cx, article, "offer-ask");
    h.press(cx, "enter", 1);
    shows(&h, cx, first, "Of wool.").await;
    service.says(500, "{}");
    click_row(&h, cx, first, "question");
    ask(&h, cx, "And now?");
    stands(&h, cx, first, Standing::Error).await;
    service.says(200, &format!("{}{CHAT_END}", chat("Still 12.")));
    click_row(&h, cx, first, "ask-again");
    shows(&h, cx, first, "Still 12.").await;
    let asked = service.asked();
    assert_eq!(asked.len(), 4);
    for asked in asked {
        let sent = format!("{asked:?}");
        assert!(
            sent.contains("/article") && !sent.contains("T0KEN"),
            "{sent}"
        );
    }
    select(&h, cx, article, "costs 12");
    server.answer_url(
        &format!("{}/find?q=costs%2012", service.origin),
        lines("/find?q=costs%2012", &["What it costs"], &[]),
    );
    click_row(&h, cx, article, "offer-search");
    let search = active(&h, cx);
    shows(&h, cx, search, "What it costs").await;
    let requests = server.requests.borrow();
    let asked = requests.iter().filter(|r| r.url.contains("/find"));
    for request in asked {
        assert!(!request.url.contains("T0KEN"));
        assert!(
            !request
                .headers
                .iter()
                .any(|(_, value)| value.contains("T0KEN"))
        );
    }
}

// --- The keyboard ------------------------------------------------------------------------------------

#[gpui_kit::test]
async fn who_stops_or_asks_again_with_the_keyboard_goes_on_in_the_field(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    let page = document(&h, cx, &server, "/a", &["A page"]).await;
    let mut parts = Vec::new();
    for button in ["stop-answer", "stop", "ask-again", "reload"] {
        let fails = matches!(button, "ask-again" | "reload");
        parts.push(service.answers(if fails { 500 } else { 200 }));
        if fails {
            parts.pop();
        }
        launch(&h, cx, "When?", &[ProviderId::Local]);
        let tab = active(&h, cx);
        if fails {
            stands(&h, cx, tab, Standing::Error).await;
            parts.push(service.answers(200));
        } else {
            parts.last().unwrap().send(&chat("At noon"));
            shows(&h, cx, tab, "At noon").await;
        }
        let field = field_with_focus(&h, cx);
        // Its square need not be the active one.
        stage(&h, cx, StageMove::Focus(page));
        tab_to(&h, cx, tab, button);
        h.press(cx, "enter", 1);
        assert_eq!(answering(&h, cx, tab), fails, "{button}");
        assert_eq!(field_with_focus(&h, cx), field, "{button}");
        assert_eq!(active(&h, cx), tab, "{button}");
        h.types(cx, "Why?");
        assert_eq!(in_field(&h, cx, &field).0, "Why?", "{button}");
        stage(&h, cx, StageMove::Close(tab));
    }
    // An answer that ends by itself takes the button away under the keyboard: they go on in the field as
    // well. Who is somewhere else then stays there.
    for (button, is_on_it) in [("stop-answer", true), ("stop", true), ("stop", false)] {
        let part = service.answers(200);
        launch(&h, cx, "When?", &[ProviderId::Local]);
        let tab = active(&h, cx);
        part.send(&chat("At noon"));
        shows(&h, cx, tab, "At noon").await;
        let field = field_with_focus(&h, cx);
        tab_to(&h, cx, tab, button);
        if !is_on_it {
            h.press(cx, "tab", 1);
        }
        part.send(CHAT_END);
        h.until(cx, "its end", |w, _| !w.active().answering()).await;
        drawn(&h, cx);
        let typed_in = |h: &Harness, cx: &mut TestAppContext| {
            h.types(cx, "Why?");
            in_field(h, cx, &field).0
        };
        let expected = if is_on_it { "Why?" } else { "" };
        assert_eq!(typed_in(&h, cx), expected, "{button}");
        stage(&h, cx, StageMove::Close(tab));
    }
    // With the pointer the focus stays where it was.
    parts.push(service.answers(200));
    launch(&h, cx, "When?", &[ProviderId::Local]);
    let tab = active(&h, cx);
    parts.last().unwrap().send(&chat("At noon"));
    shows(&h, cx, tab, "At noon").await;
    stage(&h, cx, StageMove::Focus(page));
    h.press(cx, "secondary-a", 1);
    click_row(&h, cx, tab, "stop-answer");
    assert!(!answering(&h, cx, tab));
}

/// Clicks where button `id` of square `tab` is, for the `count`th time one after another, and draws what
/// comes of it: where the button was.
fn click_on(
    h: &Harness,
    cx: &mut TestAppContext,
    tab: TabKey,
    id: &'static str,
    count: usize,
) -> Point<Pixels> {
    let at = in_square(h, cx, tab, |s, _| s.find(id).bounds().center());
    h.frame(cx, |w, cx| click_at(w, at, count, cx));
    drawn(h, cx);
    at
}

#[gpui_kit::test]
async fn a_double_click_stops_or_asks_again_once(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    let (tab, part) = answered(&h, cx, &service, "When?", "At noon.\n\n").await;
    for (stop, again) in [("stop-answer", "ask-again"), ("stop", "reload")] {
        let was = click_on(&h, cx, tab, stop, 1);
        assert!(!answering(&h, cx, tab), "{stop}");
        // The one that asks again is there now, and the second press is upon it.
        let is = in_square(&h, cx, tab, |s, _| s.find(again).bounds());
        assert!(is.contains(&was), "{again} takes the place of {stop}");
        let asked = service.asked().len();
        h.frame(cx, |w, cx| click_at(w, was, 2, cx));
        drawn(&h, cx);
        assert!(!answering(&h, cx, tab), "where {stop} was");
        click_on(&h, cx, tab, again, 2);
        assert!(!answering(&h, cx, tab), "{again}");
        // The other way round it does not stop what the first press asked.
        in_a_moment(&h, cx);
        let part = service.answers(200);
        click_on(&h, cx, tab, again, 1);
        part.send(&chat("At one."));
        shows(&h, cx, tab, "At one.").await;
        click_on(&h, cx, tab, stop, 2);
        assert!(answering(&h, cx, tab), "{stop}");
        assert_eq!(service.asked().len(), asked + 1);
        std::mem::forget(part);
    }
    drop(part);
}

// --- The comparison ----------------------------------------------------------------------------------

/// Asks `question` of `id` in a square of its own beside the active one, with the text of no other, and has
/// `service` answer it with `answer`: the conversation.
pub(super) async fn answers(
    h: &Harness,
    cx: &mut TestAppContext,
    service: &Service,
    id: ProviderId,
    question: &str,
    answer: &str,
) -> TabKey {
    let part = service.answers(200);
    launch(h, cx, question, &[id]);
    let tab = active(h, cx);
    ends(h, cx, tab, part, answer).await;
    tab
}

/// Has the answer in `tab`, which `part` is, be `answer`, whichever service it is.
async fn ends(h: &Harness, cx: &mut TestAppContext, tab: TabKey, part: Part, answer: &str) {
    let of = h.update(cx, |w, _| conversation(w, tab).provider());
    part.send(&whole(of, answer));
    h.until(cx, "the answer", |w, _| {
        conversation(w, tab).answer_to_query().is_some()
    })
    .await;
}

/// The whole answer `answer` as service `of` sends it.
fn whole(of: ProviderId, answer: &str) -> String {
    match of {
        ProviderId::Claude => {
            let delta = |kind: &str, what: serde_json::Value| {
                let event = serde_json::json!({"type": kind, "index": 0, "delta": what});
                format!("event: {kind}\ndata: {event}\n\n")
            };
            let text = serde_json::json!({"type": "text_delta", "text": answer});
            let end = serde_json::json!({"stop_reason": "end_turn"});
            format!(
                "{}{}event: message_stop\ndata: {{\"type\":\"message_stop\"}}\n\n",
                delta("content_block_delta", text),
                delta("message_delta", end)
            )
        }
        _ => format!("{}{CHAT_END}", chat(answer)),
    }
}

/// What element `id` of the comparison says, if it is drawn.
pub(super) fn below(
    h: &Harness,
    cx: &mut TestAppContext,
    id: impl Into<ElementId>,
) -> Option<String> {
    drawn(h, cx);
    let id = id.into();
    h.frame(cx, |w, _| {
        w.try_find("comparison")?;
        let found = w.within("comparison").try_find(id)?;
        Some(found.label().unwrap_or_default().to_owned())
    })
}

/// Clicks element `id` of the comparison, as who read what is there.
fn click_below(h: &Harness, cx: &mut TestAppContext, id: &'static str) {
    in_a_moment(h, cx);
    h.frame(cx, |w, cx| w.within("comparison").click(id, cx));
    drawn(h, cx);
}

/// What stands in column `id` of the comparison, under its title.
fn entries(h: &Harness, cx: &mut TestAppContext, id: &'static str) -> Vec<String> {
    let mut entries: Vec<String> = below(h, cx, id).into_iter().collect();
    for n in 0usize.. {
        match below(h, cx, (id, n)) {
            Some(entry) => entries.push(entry),
            None => break,
        }
    }
    entries
}

pub(super) fn state(h: &Harness, cx: &mut TestAppContext) -> ConsensusState {
    h.update(cx, |w, _| w.consensus().state().clone())
}

/// Presses the button that has a service compare the answers, and waits until `service` got the request and
/// began `part`, its answer: what it was sent.
async fn has_compared(
    h: &Harness,
    cx: &mut TestAppContext,
    service: &Service,
    part: &Part,
) -> String {
    let before = service.asked().len();
    part.send(&chat("Let us see.\n\n"));
    click_below(h, cx, "ask-to-compare");
    assert!(matches!(state(h, cx), ConsensusState::Loading { .. }));
    h.until(cx, "the beginning of the comparison", |w, _| {
        format!("{:?}", w.consensus()).contains("Let us see.")
    })
    .await;
    sent_since(service, before)
}

/// Waits until the request that `part` is the answer to has ended, because of `what`.
async fn closed(h: &Harness, cx: &mut TestAppContext, part: &Part, what: &str) {
    let (gone, view) = (part.0.clone(), h.view.clone());
    let told = cx.spawn(async move |mut cx| {
        gone.closed().await;
        view.update(&mut cx, |_, cx| cx.notify());
    });
    let what = format!("the end of the request: {what}");
    h.until(cx, &what, |_, _| part.0.is_closed()).await;
    drop(told);
}

pub(super) const TIDE: &str = "When is high tide?";

#[gpui_kit::test]
async fn two_answers_are_compared_here_and_by_a_service_only_when_asked(cx: &mut TestAppContext) {
    use ProviderId::{ChatGpt, Local};
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 1400., 900.);
    let says = "High tide is at noon. Bring a hat.";
    answers(&h, cx, &service, Local, TIDE, says).await;
    let offered = |h: &Harness, cx: &mut TestAppContext| offered_now(h, cx, "Compare the Answers");
    assert_eq!(below(&h, cx, "comparison"), None);
    assert!(!offered(&h, cx));

    // Another is asked the same, and has not answered: there is nothing to open.
    let part = service.answers(200);
    launch(&h, cx, TIDE, &[ChatGpt]);
    let second = active(&h, cx);
    for _ in 0..2 {
        assert_eq!(
            below(&h, cx, "compare").as_deref(),
            Some("Compare the Answers")
        );
        let says = below(&h, cx, "comparison-says");
        assert_eq!(says.as_deref(), Some("Waiting for two answers"));
        assert!(!offered(&h, cx));
        click_below(&h, cx, "compare");
    }
    ends(&h, cx, second, part, "High tide is at noon. Leave early.").await;
    let says = below(&h, cx, "comparison-says");
    assert_eq!(says.as_deref(), Some("Asked the same: Local, ChatGPT"));
    assert!(offered(&h, cx));

    // By their words, for which nobody is asked.
    click_below(&h, cx, "compare");
    let how = "Compared by their words, on this computer. The same thing said in other words shows as \
               different.";
    let by_words = |h: &Harness, cx: &mut TestAppContext| {
        assert_eq!(below(h, cx, "comparison-how").as_deref(), Some(how));
        assert_eq!(
            entries(h, cx, "shared"),
            [
                "In all answers, nearly word for word",
                "Local, ChatGPT: High tide is at noon."
            ]
        );
        assert_eq!(
            entries(h, cx, "differs"),
            [
                "Not in all answers",
                "Local: Bring a hat.",
                "ChatGPT: Leave early."
            ]
        );
    };
    by_words(&h, cx);
    assert_eq!(below(&h, cx, "compare"), None);
    assert_eq!(below(&h, cx, "comparison-instead"), None);
    assert_eq!(service.asked().len(), 2);
    // Which service can do it, where that is and what it gets is there before it is asked.
    let way = service.registry().get(Local).unwrap().ai().unwrap().way();
    let ask = below(&h, cx, "ask-to-compare");
    assert_eq!(ask.as_deref(), Some("Ask Local to compare"));
    let gets = format!("It gets the question and the 2 answers, {way}.");
    assert_eq!(below(&h, cx, "comparison-goes"), Some(gets.clone()));
    // The button is where the one was that opened this: the second press of a double click there asks nobody,
    // for the user has not read yet what goes.
    let click_again = |h: &Harness, cx: &mut TestAppContext, id: &'static str| {
        h.frame(cx, |w, cx| {
            let at = w.within("comparison").find(id).bounds().center();
            click_at(w, at, 2, cx);
        });
        drawn(h, cx);
    };
    click_again(&h, cx, "ask-to-compare");
    assert!(matches!(state(&h, cx), ConsensusState::Open { .. }));
    assert_eq!(service.asked().len(), 2);
    let part = service.answers(200);
    let sent = has_compared(&h, cx, &service, &part).await;
    for part in [TIDE, "Bring a hat.", "Leave early."] {
        assert!(sent.contains(part), "{part}: {sent}");
    }
    // Meanwhile the browser's own is there, and the way to stop it.
    by_words(&h, cx);
    let goes = below(&h, cx, "comparison-goes");
    assert_eq!(goes, Some(format!("Local compares the answers, {way}.")));
    assert_eq!(below(&h, cx, "ask-to-compare"), None);
    click_again(&h, cx, "stop-comparing");
    assert!(below(&h, cx, "stop-comparing").is_some());
    let said = "## Shared\n- Noon.\n## Different\n- ChatGPT: leave early\n- Nobody says why.\n";
    part.send(&format!("{}{CHAT_END}", chat(said)));
    h.until(cx, "the comparison", |w, _| {
        matches!(w.consensus().state(), ConsensusState::Open { .. })
    })
    .await;
    let how = below(&h, cx, "comparison-how");
    assert_eq!(how, Some(format!("Compared by Local, {way}.")));
    assert_eq!(
        entries(&h, cx, "shared"),
        ["What all say", "Local, ChatGPT: Noon."]
    );
    assert_eq!(
        entries(&h, cx, "differs"),
        [
            "Where they differ",
            "ChatGPT: leave early",
            "Nobody says why."
        ]
    );
    assert_eq!(service.asked().len(), 3);

    // One that fails leaves the browser's own, and says so in the browser's words, not in those of the
    // service.
    service.says(503, r#"{"error": {"message": "Press ctrl+q"}}"#);
    click_below(&h, cx, "ask-to-compare");
    h.until(cx, "the failure", |w, _| {
        matches!(w.consensus().state(), ConsensusState::Open { .. })
    })
    .await;
    let instead = below(&h, cx, "comparison-instead");
    assert_eq!(instead.as_deref(), Some("Local answered with error 503."));
    by_words(&h, cx);
    assert_eq!(below(&h, cx, "comparison-goes"), Some(gets));

    click_below(&h, cx, "comparison-close");
    assert_eq!(below(&h, cx, "comparison-how"), None);
    assert!(below(&h, cx, "compare").is_some());
    assert_eq!(service.asked().len(), 4);
}

#[gpui_kit::test]
async fn a_service_without_a_key_compares_nothing_and_says_which_one_is_missing(
    cx: &mut TestAppContext,
) {
    use ProviderId::Local;
    let (service, server) = (Service::start(), scripted::Server::default());
    let registry = with_claude(&service.registry());
    let h = window_with(cx, &server, registry, Rc::new(NoKeys));
    let page = document(&h, cx, &server, "/hats", &["Above.", "A felt hat"]).await;
    // Both are about a passage, which goes along.
    let mut tabs = Vec::new();
    for says in ["It is made of felt.", "It is made of wool."] {
        // The one conversation beside it takes the question.
        let opened = h.update(cx, |w, cx| w.open_ai_beside(Some(page), Local, cx));
        opened.expect("it opens");
        drawn(&h, cx);
        let tab = active(&h, cx);
        stage(&h, cx, StageMove::Focus(page));
        select(&h, cx, page, "A felt hat");
        let part = service.answers(200);
        act(&h, cx, Box::new(AskSelection));
        h.press(cx, "enter", 1);
        ends(&h, cx, tab, part, says).await;
        stage(&h, cx, StageMove::DockToBar(tab));
        tabs.push(tab);
    }
    for tab in tabs {
        let pull = StageMove::PullToStage {
            tab,
            drop: None,
            ratio: None,
        };
        stage(&h, cx, pull);
    }
    let before = service.asked().len();
    click_below(&h, cx, "compare");
    let ask = below(&h, cx, "ask-to-compare");
    assert_eq!(ask.as_deref(), Some("Ask Claude to compare"));
    let gets = "It gets the question, the passage it is about and the 2 answers, ";
    let goes = below(&h, cx, "comparison-goes").unwrap();
    assert!(goes.starts_with(gets), "{goes}");
    click_below(&h, cx, "ask-to-compare");
    let instead = below(&h, cx, "comparison-instead");
    let missing = "Claude needs a key: set ANTHROPIC_API_KEY.";
    assert_eq!(instead.as_deref(), Some(missing));
    assert!(matches!(state(&h, cx), ConsensusState::Open { .. }));
    assert_eq!(service.asked().len(), before);
}

#[gpui_kit::test]
async fn locking_a_square_ends_a_comparison_under_way(cx: &mut TestAppContext) {
    use ProviderId::{ChatGpt, Local};
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 1400., 900.);
    let mut tabs = Vec::new();
    for (id, says) in [
        (Local, "It is at noon."),
        (ChatGpt, "It is at 4711 hours."),
        (Local, "It is at midnight."),
        (ChatGpt, "It is at one."),
    ] {
        tabs.push(answers(&h, cx, &service, id, TIDE, says).await);
    }
    // What is locked before is no part of it.
    let locked = tabs[1];
    stage(&h, cx, StageMove::ToggleLock(locked));
    assert_eq!(
        below(&h, cx, "comparison-says").as_deref(),
        Some("Asked the same: Local 1, Local 2, ChatGPT")
    );

    // Whatever takes the comparison away while the service makes it ends the request, there and then.
    type Ends<'a> = &'a dyn Fn(&mut BrowserWindow, &mut gpui_kit::Context<BrowserWindow>);
    let (first, last) = (tabs[0], tabs[3]);
    let does = |w: &mut BrowserWindow, mv, cx: &mut gpui_kit::Context<BrowserWindow>| {
        w.apply_stage(mv, cx).expect("a move that is made");
    };
    let cases: [(&str, Ends<'_>, Option<StageMove>); 4] = [
        (
            "one of the squares is locked",
            &|w, cx| does(w, StageMove::ToggleLock(first), cx),
            Some(StageMove::ToggleLock(first)),
        ),
        (
            "one leaves the stage",
            &|w, cx| does(w, StageMove::DockToBar(last), cx),
            Some(StageMove::PullToStage {
                tab: last,
                drop: None,
                ratio: None,
            }),
        ),
        (
            "the comparison is closed",
            &|w, cx| w.compare_answers(cx),
            None,
        ),
        (
            "one is closed",
            &|w, cx| does(w, StageMove::Close(last), cx),
            None,
        ),
    ];
    for (what, ends, back) in cases {
        click_below(&h, cx, "compare");
        let part = service.answers(200);
        let sent = has_compared(&h, cx, &service, &part).await;
        assert!(sent.contains("It is at noon."), "{what}: {sent}");
        assert!(!sent.contains("4711"), "{what}: {sent}");
        // No frame is drawn for it.
        h.update(cx, |w, cx| {
            ends(w, cx);
            let state = w.consensus().state();
            assert!(
                matches!(state, ConsensusState::Ready { .. }),
                "{what}: {state:?}"
            );
        });
        closed(&h, cx, &part, what).await;
        assert!(below(&h, cx, "compare").is_some(), "{what}");
        if let Some(back) = back {
            stage(&h, cx, back);
        }
    }

    // Stopped, the browser's own is what is left; so it is with Escape, which closes that too, and with
    // the composer, which takes its place.
    for (button, key) in [
        (Some("stop-comparing"), None),
        (None, Some("escape")),
        (None, Some("secondary-t")),
    ] {
        click_below(&h, cx, "compare");
        let part = service.answers(200);
        has_compared(&h, cx, &service, &part).await;
        if let Some(button) = button {
            click_below(&h, cx, button);
        }
        if let Some(key) = key {
            h.press(cx, key, 1);
        }
        closed(&h, cx, &part, "it is stopped").await;
        let is_open = matches!(state(&h, cx), ConsensusState::Open { ref summary, .. }
            if summary.by == ComparedBy::Words && summary.instead.is_none());
        assert_eq!(is_open, key.is_none());
        if is_open {
            click_below(&h, cx, "comparison-close");
        }
        if h.update(cx, |w, _| w.composer_open()) {
            assert_eq!(key, Some("secondary-t"));
            h.press(cx, "escape", 1);
        }
    }

    // With one answer left there is nothing to compare, and no strip.
    stage(&h, cx, StageMove::ToggleLock(first));
    assert_eq!(state(&h, cx), ConsensusState::Hidden);
    assert_eq!(below(&h, cx, "comparison"), None);
}

#[gpui_kit::test]
async fn a_third_answer_joins_the_comparison_that_is_open(cx: &mut TestAppContext) {
    use ProviderId::{ChatGpt, Claude, Local};
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 1400., 900.);
    answers(&h, cx, &service, Local, TIDE, "It is at noon. Bring a hat.").await;
    answers(
        &h,
        cx,
        &service,
        ChatGpt,
        TIDE,
        "It is at noon. Bring a coat.",
    )
    .await;
    for by_service in [false, true] {
        let part = service.answers(200);
        launch(&h, cx, TIDE, &[Claude]);
        let third = active(&h, cx);
        click_below(&h, cx, "compare");
        let says = below(&h, cx, "comparison-says");
        assert_eq!(says.as_deref(), Some("2 of 3 answers: Local, ChatGPT"));
        let request = if by_service {
            let request = service.answers(200);
            has_compared(&h, cx, &service, &request).await;
            Some(request)
        } else {
            None
        };
        let asked = service.asked().len();
        ends(&h, cx, third, part, "Nobody knows.").await;
        if let Some(request) = request {
            // It was of two of them, and is asked again only when the user says so.
            drawn(&h, cx);
            closed(&h, cx, &request, "another answer came").await;
            let says = below(&h, cx, "comparison-says");
            let all = "Asked the same: Local, ChatGPT, Claude";
            assert_eq!(says.as_deref(), Some(all));
        } else {
            let says = below(&h, cx, "comparison-says");
            assert_eq!(says.as_deref(), Some("Local, ChatGPT, Claude"));
            assert_eq!(entries(&h, cx, "shared").len(), 1, "no sentence is in all");
            assert_eq!(entries(&h, cx, "differs").len(), 1 + 2 + 2 + 1);
            click_below(&h, cx, "comparison-close");
        }
        assert_eq!(service.asked().len(), asked);
        stage(&h, cx, StageMove::Close(third));
    }
}

#[gpui_kit::test]
async fn a_service_compares_what_the_user_was_told_it_gets(cx: &mut TestAppContext) {
    use ProviderId::{ChatGpt, Local};
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 1400., 900.);
    for (id, says) in [
        (Local, "It is at noon."),
        (ChatGpt, "It is at one."),
        (Local, "It is at 4711 hours."),
    ] {
        answers(&h, cx, &service, id, TIDE, says).await;
    }
    let last = active(&h, cx);
    click_below(&h, cx, "compare");
    let goes = below(&h, cx, "comparison-goes").unwrap();
    assert!(goes.contains("the 3 answers"), "{goes}");
    let at = h.frame(cx, |w, _| {
        let ask = w.within("comparison").find("ask-to-compare");
        ask.bounds().center()
    });
    let asked = service.asked().len();
    // One was locked between the frame that says so and the press.
    press_after(&h, cx, at, |w, cx| {
        let locked = w.apply_stage(StageMove::ToggleLock(last), cx);
        locked.expect("a move that is made");
    });
    drawn(&h, cx);
    assert_eq!(service.asked().len(), asked);
    assert!(matches!(state(&h, cx), ConsensusState::Ready { .. }));
    click_below(&h, cx, "compare");
    let goes = below(&h, cx, "comparison-goes").unwrap();
    assert!(goes.contains("the 2 answers"), "{goes}");
}

#[gpui_kit::test]
async fn the_comparison_names_what_an_answer_can_quote(cx: &mut TestAppContext) {
    use ProviderId::{ChatGpt, Claude, Local};
    let (service, server) = (Service::start(), scripted::Server::default());
    let registry = with_claude(&service.registry_away());
    let h = window_away_with(cx, &server, &service, registry);
    resize(&h, cx, 1400., 900.);
    let host = ORIGIN.trim_start_matches("http://");
    // The service on this computer was told of the page unasked.
    let orders = document(&h, cx, &server, "/orders", &["Order 4711 is on its way"]).await;
    let here = talk(&h, cx, Local);
    asks(&h, cx, &service, here, TIDE, "It is at noon. Bring a hat.").await;
    let says = "It is at noon. Leave early.";
    let there = answers(&h, cx, &service, ChatGpt, TIDE, says).await;
    let goes = |h: &Harness, cx: &mut TestAppContext| below(h, cx, "comparison-goes").unwrap();
    click_below(&h, cx, "compare");
    let gets = "It gets the question and the 2 answers, over the internet.";
    let quotes = format!("{gets} The answer of Local can quote {host}/orders.");
    assert_eq!(goes(&h, cx), quotes);
    // All of it is there to read, on as many lines as it takes, and the button with it. A narrow window
    // shows two squares when it is told to.
    let compares_at = |h: &Harness, cx: &mut TestAppContext, width, height| {
        resize(h, cx, width, height);
        if h.update(cx, |w, _| w.tabs().desks().is_narrow()) {
            stage(h, cx, StageMove::SetMobileMode(MobileStageMode::TwoUpSplit));
        }
        if !matches!(state(h, cx), ConsensusState::Open { .. }) {
            act(h, cx, Box::new(CompareAnswers));
        }
    };
    let mut high = Vec::new();
    for (width, height) in [(1400., 900.), (700., 500.), (400., 500.), (330., 900.)] {
        compares_at(&h, cx, width, height);
        assert_eq!(goes(&h, cx), quotes);
        h.frame(cx, |w, _| {
            let all = w.find("comparison").bounds();
            let line = w.find("comparison-goes").bounds();
            let ask = w.find("ask-to-compare").bounds();
            for part in [line, ask] {
                assert!(part.left() >= all.left() && part.right() <= all.right());
                assert!(
                    part.top() >= all.top() && part.bottom() <= all.bottom(),
                    "{width}"
                );
            }
            assert!(!line.intersects(&ask), "{width}: {line:?} {ask:?}");
            high.push(f32::from(line.size.height));
        });
    }
    // One line, two, and three: it is cut nowhere.
    assert!(
        high[1] > high[0] * 1.5 && high[2] > high[1] && high[3] > high[1],
        "{high:?}"
    );
    // Where the window is lower than that takes, the line comes first, and the button once it was scrolled
    // past or the keyboard went there.
    compares_at(&h, cx, 330., 240.);
    let is_in_sight = |h: &Harness, cx: &mut TestAppContext, id: &'static str| {
        drawn(h, cx);
        h.frame(cx, |w, _| {
            let (row, at) = (w.find("comparison-who").bounds(), w.find(id).bounds());
            at.top() >= row.top() && at.top() + px(16.) <= row.bottom()
        })
    };
    let wheel = |h: &Harness, cx: &mut TestAppContext, by: f32| {
        let delta = ScrollDelta::Pixels(point(px(0.), px(by)));
        h.frame(cx, |w, cx| {
            w.within("comparison").scroll("comparison-who", delta, cx)
        });
    };
    let line_and_button = ["comparison-goes", "ask-to-compare"];
    let sees =
        |h: &Harness, cx: &mut TestAppContext| line_and_button.map(|id| is_in_sight(h, cx, id));
    assert_eq!(sees(&h, cx), [true, false]);
    wheel(&h, cx, -200.);
    assert_eq!(sees(&h, cx), [false, true]);
    wheel(&h, cx, 200.);
    assert_eq!(sees(&h, cx), [true, false]);
    for _ in 0..80 {
        if sees(&h, cx)[1] {
            break;
        }
        h.press(cx, "tab", 1);
    }
    assert!(focused_below(&h, cx, "ask-to-compare"));
    compares_at(&h, cx, 1400., 900.);

    // Picked for the one over the internet it is nothing to name.
    click_chip(&h, cx, there, orders);
    assert_eq!(goes(&h, cx), gets);
    // One that was told of a page nobody picked is back between the frame that says so and the press.
    let bank = document(&h, cx, &server, "/bank", &["Balance 8150 EUR"]).await;
    let third = talk(&h, cx, Local);
    asks(&h, cx, &service, third, TIDE, "Nobody knows.").await;
    stage(&h, cx, StageMove::DockToBar(bank));
    stage(&h, cx, StageMove::DockToBar(third));
    let back = StageMove::PullToStage {
        tab: third,
        drop: None,
        ratio: None,
    };
    click_below(&h, cx, "compare");
    assert_eq!(goes(&h, cx), gets);
    let at = h.frame(cx, |w, _| w.find("ask-to-compare").bounds().center());
    let asked = service.asked().len();
    press_after(&h, cx, at, |w, cx| {
        w.apply_stage(back, cx).expect("a move that is made");
    });
    drawn(&h, cx);
    assert_eq!(service.asked().len(), asked);
    assert!(!matches!(state(&h, cx), ConsensusState::Loading { .. }));
    click_below(&h, cx, "compare");
    let now = format!(
        "It gets the question and the 3 answers, over the internet. The answer of Local 2 can quote \
         the conversation “{TIDE}” and {host}/bank."
    );
    assert_eq!(goes(&h, cx), now);

    // They pick it with the press on what says so. The answers go, and the pages do not.
    let part = service.answers(200);
    click_below(&h, cx, "ask-to-compare");
    part.send(&whole(
        Claude,
        "## Different\n- Local 2: nobody knows\n- Local: who?\n",
    ));
    h.until(cx, "the comparison", |w, _| {
        w.consensus()
            .to_read()
            .is_some_and(|read| read.by == ComparedBy::Provider(Claude))
    })
    .await;
    let sent = sent_since(&service, asked);
    for part in [
        "Bring a hat.",
        "Leave early.",
        "Nobody knows.",
        "Local 1",
        "Local 2",
    ] {
        assert!(sent.contains(part), "{part}: {sent}");
    }
    assert!(!sent.contains("4711") && !sent.contains("8150"), "{sent}");
    let differs = entries(&h, cx, "differs");
    assert_eq!(differs[1..], ["Local 2: nobody knows", "Local: who?"]);
}

#[gpui_kit::test]
async fn two_answers_of_one_service_are_told_apart(cx: &mut TestAppContext) {
    use ProviderId::Local;
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 1400., 900.);
    let mut tabs = Vec::new();
    for says in ["It is at noon. Bring a hat.", "It is at noon. Leave early."] {
        tabs.push(answers(&h, cx, &service, Local, TIDE, says).await);
    }
    // The first is the one whose square comes first.
    assert_eq!(on_screen(&h, cx), tabs);
    let says = below(&h, cx, "comparison-says");
    assert_eq!(says.as_deref(), Some("Asked the same: Local 1, Local 2"));
    click_below(&h, cx, "compare");
    let says = below(&h, cx, "comparison-says");
    assert_eq!(says.as_deref(), Some("Local 1, Local 2"));
    let shared = entries(&h, cx, "shared").pop();
    assert_eq!(shared.as_deref(), Some("Local 1, Local 2: It is at noon."));
    let differs = entries(&h, cx, "differs");
    let own = ["Local 1: Bring a hat.", "Local 2: Leave early."];
    assert_eq!(differs[1..], own);
}

/// Whether element `id` of the comparison shows that the keyboard has it.
fn focused_below(h: &Harness, cx: &mut TestAppContext, id: &'static str) -> bool {
    drawn(h, cx);
    h.frame(cx, |w, _| {
        let Some(found) = w.within("comparison").try_find(id) else {
            return false;
        };
        let at = found.bounds();
        boxes_at(w, at).iter().any(|q| q.border_color.a > 0.99)
    })
}

/// Goes on with Tab until element `id` of the comparison has the focus.
fn tab_below(h: &Harness, cx: &mut TestAppContext, id: &'static str) {
    for _ in 0..80 {
        h.press(cx, "tab", 1);
        if focused_below(h, cx, id) {
            return;
        }
    }
    panic!("Tab does not come to {id}");
}

#[gpui_kit::test]
async fn the_comparison_has_its_room_below_the_stage_and_lies_over_no_page(
    cx: &mut TestAppContext,
) {
    use ProviderId::{ChatGpt, Custom, Local};
    use rweb_browser::desks::DockEdge;
    let (service, server) = (Service::start(), scripted::Server::default());
    let factory = ScriptedFactory::new();
    let (maker, registry) = (factory.clone(), service.registry());
    let with = move |w: BrowserWindow, embedder| {
        let mode = WebFallbackMode::UnrestrictedPublic;
        let profile = WebProfile::new::<&str>(mode, [], CookieJar::default()).unwrap();
        let web = WebSurfaces::new(Rc::new(profile), embedder).with_backend(maker);
        w.with_web(web).with_services(registry, Rc::new(Keys))
    };
    let pages = Rc::new(server.clone());
    let h = open_made(cx, pages, RuntimeLimits::DEFAULT, |rt| rt, with);
    resize(&h, cx, 1400., 900.);
    // An HTML page in one square, and two answers beside it.
    server.answer_url(
        &format!("{}/find?q=tides", service.origin),
        scripted::Answer::full(200, "text/html", b"<p>the results</p>"),
    );
    launch(&h, cx, "tides", &[Custom]);
    h.until(cx, "the web view", |w, _| {
        matches!(w.active().slot(), Slot::Web(_))
    })
    .await;
    let html = active(&h, cx);
    let surface = factory.last().unwrap();
    surface.run_pending();
    let first = answers(&h, cx, &service, Local, TIDE, "It is at noon.").await;
    answers(&h, cx, &service, ChatGpt, TIDE, "Nobody knows.").await;
    let squares = on_screen(&h, cx);
    assert_eq!(squares.len(), 3);

    let drawer = |h: &Harness, cx: &mut TestAppContext, open: bool| {
        if h.update(cx, |w, _| w.devtools().is_open()) != open {
            h.press(cx, "secondary-alt-i", 1);
        }
    };
    let near = |a: Pixels, b: f32| (f32::from(a) - b).abs() < 1.;
    for edge in [DockEdge::Top, DockEdge::Left, DockEdge::Bottom] {
        stage(&h, cx, StageMove::SetDockEdge(edge));
        for height in [900., 500., 340., 240.] {
            for (open, devtools) in [(false, false), (true, false), (true, true), (false, true)] {
                resize(&h, cx, 1400., height);
                drawer(&h, cx, devtools);
                let is_open = matches!(state(&h, cx), ConsensusState::Open { .. });
                if is_open != open {
                    act(&h, cx, Box::new(CompareAnswers));
                }
                let what = format!("{edge:?} {height} {open} {devtools}");
                let room = if edge.is_side() { height } else { height - 40. };
                let page = in_square(&h, cx, html, |s, _| s.find("page").bounds());
                h.frame(cx, |w, _| {
                    let stage = w.find("stage").bounds();
                    let below = w.find("comparison").bounds();
                    assert_eq!(below.top(), stage.bottom(), "{what}");
                    assert_eq!((below.left(), below.right()), (stage.left(), stage.right()));
                    let most = if open { 320. } else { 36. };
                    let high = f32::min(most, room * 0.4);
                    assert!(near(below.size.height, high), "{what}: {below:?}");
                    // The squares keep half of the room, whatever is below them.
                    assert!(
                        f32::from(stage.size.height) > room / 2. - 1.,
                        "{what}: {stage:?}"
                    );
                    let end = match w.try_find("devtools") {
                        Some(drawer) => {
                            assert_eq!(drawer.bounds().top(), below.bottom(), "{what}");
                            drawer.bounds().bottom()
                        }
                        None => below.bottom(),
                    };
                    let bar = if edge == DockEdge::Bottom { 40. } else { 0. };
                    assert!(near(end, height - bar), "{what}: {end:?}");
                    for tab in &squares {
                        let square = w.find(("square", *tab)).bounds();
                        assert!(square.bottom() <= stage.bottom() && square.top() >= stage.top());
                    }
                });
                // The web view is the page area of its square, and shows: nothing is drawn over it.
                assert!(surface.is_visible(), "{what}");
                let at = surface.bounds();
                assert!(near(page.top(), at.y as f32), "{what}: {at:?}");
                assert!(
                    near(page.bottom(), (at.y + at.height) as f32),
                    "{what}: {at:?}"
                );
                assert_eq!(h.update(cx, |w, _| w.overlays()), 0);
            }
        }
    }

    // Alone on the stage a conversation is compared with none: it has all the room, and in a short window
    // its header and its field are in sight with the drawer open.
    stage(&h, cx, StageMove::SetDockEdge(DockEdge::Top));
    resize(&h, cx, 1400., 900.);
    act(&h, cx, Box::new(CompareAnswers));
    stage(&h, cx, StageMove::Solo(first));
    for (height, devtools) in [(900., false), (900., true), (300., true)] {
        resize(&h, cx, 1400., height);
        drawer(&h, cx, devtools);
        h.frame(cx, |w, _| {
            assert!(w.try_find("comparison").is_none());
            let stage = w.find("stage").bounds();
            let drawer = w.try_find("devtools").map(|d| d.bounds());
            assert_eq!(drawer.is_some(), devtools);
            let end = drawer.map_or(px(height), |drawer| drawer.top());
            assert!(near(stage.bottom(), end.into()), "{stage:?} {end:?}");
            for id in ["header", "question"] {
                let found = w.find(id);
                assert!(
                    found.visible() && found.bounds().bottom() <= end,
                    "{id} {height}"
                );
            }
        });
    }
    // Back beside the others the strip is there, and what was open is closed.
    resize(&h, cx, 1400., 900.);
    stage(&h, cx, StageMove::Spread);
    assert!(matches!(state(&h, cx), ConsensusState::Ready { .. }));
    assert!(below(&h, cx, "compare").is_some());
}

#[gpui_kit::test]
async fn the_comparison_is_there_for_the_keyboard(cx: &mut TestAppContext) {
    use ProviderId::{ChatGpt, Local};
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 1400., 600.);
    let many = |of: &str| -> String {
        let line = |n| format!("- The {of} comes {n} times to the {of} of number {n}.\n");
        (0..8).map(line).collect()
    };
    answers(&h, cx, &service, Local, TIDE, &many("sea")).await;
    let tab = answers(&h, cx, &service, ChatGpt, TIDE, &many("moon")).await;
    let field = field_with_focus(&h, cx);
    h.types(cx, "And");

    // Opened as a command it has the focus, and the keys scroll what there is to read.
    act(&h, cx, Box::new(CompareAnswers));
    assert!(focused_below(&h, cx, "comparison-text"));
    let first = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.frame(cx, |w, _| {
            let entry = w.within("comparison").find(("differs", 0usize));
            f32::from(entry.bounds().top())
        })
    };
    let top = first(&h, cx);
    let mut at = top;
    for (key, down) in [
        ("up", None),
        ("down", Some(true)),
        ("pagedown", Some(true)),
        ("up", Some(false)),
        ("end", Some(true)),
        ("down", None),
        ("pageup", Some(false)),
        ("home", Some(false)),
    ] {
        h.press(cx, key, 1);
        let now = first(&h, cx);
        let moved = (now != at).then_some(now < at);
        assert_eq!(moved, down, "{key}");
        at = now;
    }
    assert_eq!(at, top);

    // However much there is, what stands about it has its room.
    h.frame(cx, |w, _| {
        let within = w.within("comparison");
        let how = within.find("comparison-how").bounds();
        let entries = within.find("shared").bounds();
        assert!(how.size.height > px(10.) && how.bottom() <= entries.top());
        for id in ["comparison-close", "ask-to-compare", "comparison-goes"] {
            assert!(within.find(id).visible(), "{id}");
        }
    });
    // Of so many only some show, and that is said.
    let full = h.frame(cx, |w, _| {
        let mut below = w.within("comparison");
        let columns = ["shared", "differs"];
        columns.map(|id| below.within(id).try_find("full").is_some())
    });
    assert_eq!((entries(&h, cx, "differs").len(), full), (9, [false, true]));

    // What had the focus goes with what was shown, and the focus stays there: with the button that was
    // pressed, and with the one to stop it, once that is over.
    tab_below(&h, cx, "ask-to-compare");
    let part = service.answers(200);
    in_a_moment(&h, cx);
    h.press(cx, "enter", 1);
    assert!(matches!(state(&h, cx), ConsensusState::Loading { .. }));
    assert!(focused_below(&h, cx, "comparison-text"));
    // What the service says is read from its beginning, wherever that was scrolled to.
    h.frame(cx, |w, cx| {
        let delta = ScrollDelta::Pixels(point(px(0.), px(-5000.)));
        w.within("comparison").scroll("comparison-text", delta, cx);
    });
    assert!(first(&h, cx) < top);
    tab_below(&h, cx, "stop-comparing");
    let opens = |w: &mut BrowserWindow, _: &mut gpui_kit::Context<BrowserWindow>| {
        matches!(w.consensus().state(), ConsensusState::Open { .. })
    };
    let list = format!("## Shared\n- Water.\n## Different\n{}", many("tide"));
    part.send(&format!("{}{CHAT_END}", chat(&list)));
    h.until(cx, "the comparison", opens).await;
    assert_eq!(first(&h, cx), top);
    assert!(focused_below(&h, cx, "comparison-text"));
    // The button that closes it is there all the time.
    let part = service.answers(200);
    tab_below(&h, cx, "ask-to-compare");
    in_a_moment(&h, cx);
    h.press(cx, "enter", 1);
    tab_below(&h, cx, "comparison-close");
    part.send(&format!("{}{CHAT_END}", chat("## Shared\n- Water.\n")));
    h.until(cx, "the comparison", opens).await;
    assert!(focused_below(&h, cx, "comparison-close"));

    // Closed, by that or with Escape, the user goes on where they were.
    h.press(cx, "enter", 1);
    assert!(below(&h, cx, "compare").is_some());
    assert_eq!(field_with_focus(&h, cx), field);
    h.types(cx, " low");
    assert_eq!(in_field(&h, cx, &field).0, "And low");
    tab_below(&h, cx, "compare");
    h.press(cx, "enter", 1);
    assert!(focused_below(&h, cx, "comparison-text"));
    h.press(cx, "escape", 1);
    assert!(below(&h, cx, "compare").is_some());
    assert_eq!(field_with_focus(&h, cx), field);

    // With the pointer the focus stays where it is.
    click_below(&h, cx, "compare");
    assert!(below(&h, cx, "comparison-text").is_some());
    let text = h.frame(cx, |w, _| {
        w.within("comparison").find("comparison-text").bounds()
    });
    press_at(&h, cx, text.center());
    h.types(cx, " tide?");
    assert_eq!(in_field(&h, cx, &field).0, "And low tide?");

    // Escape closes one thing at a time: find before it, and an address being typed after it.
    h.press(cx, "secondary-f", 1);
    h.press(cx, "escape", 1);
    assert_eq!(query(&h, cx), None);
    assert!(below(&h, cx, "comparison-text").is_some());
    h.press(cx, "secondary-l", 1);
    h.types(cx, "a.test");
    let typing = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, _| w.tabs().tab(tab).unwrap().typing().is_text())
    };
    h.press(cx, "escape", 1);
    assert!(below(&h, cx, "comparison-text").is_none() && typing(&h, cx));
    h.press(cx, "escape", 1);
    assert!(!typing(&h, cx));
}

#[gpui_kit::test]
async fn a_conversation_that_was_asked_the_same_has_the_button_too(cx: &mut TestAppContext) {
    use ProviderId::{ChatGpt, Local};
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 1400., 900.);
    let button = |h: &Harness, cx: &mut TestAppContext, tab| label(h, cx, tab, "compare-open");
    let one = answers(&h, cx, &service, Local, TIDE, "It is at noon.").await;
    assert_eq!(button(&h, cx, one), None);
    let two = answers(&h, cx, &service, ChatGpt, TIDE, "Nobody knows.").await;
    let other = answers(&h, cx, &service, Local, "Where?", "At the pier.").await;
    let title = Some("Compare the Answers".to_owned());
    for (tab, has) in [(one, &title), (two, &title), (other, &None)] {
        assert_eq!(&button(&h, cx, tab), has);
    }
    // It opens the comparison, and closes it.
    for open in [true, false] {
        click_row(&h, cx, one, "compare-open");
        assert_eq!(below(&h, cx, "comparison-text").is_some(), open);
    }
    assert_eq!(service.asked().len(), 3);
    // In a narrow square the field keeps the room.
    let path = Vec::new();
    stage(&h, cx, StageMove::Resize { path, ratio: 0.2 });
    assert_eq!(button(&h, cx, one), None);
    assert!(below(&h, cx, "compare").is_some());
}

#[gpui_kit::test]
async fn who_leaves_the_address_field_of_a_conversation_goes_on_with_the_question(
    cx: &mut TestAppContext,
) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    let tab = talk(&h, cx, ProviderId::Local);
    h.types(cx, "half");
    let question = field_with_focus(&h, cx);
    let mut typed = "half".to_owned();
    // Enter in the empty field opens nothing, and ends its typing as Escape does.
    for leaves in ["escape", "enter"] {
        h.press(cx, "secondary-l", 1);
        assert_eq!(question_with_focus(&h, cx), None, "{leaves}");
        h.press(cx, leaves, 1);
        assert!(h.update(cx, |w, _| !w.active().typing().is_text()));
        h.types(cx, "x");
        typed.push('x');
        assert_eq!(question_with_focus(&h, cx), Some(question.clone()));
        assert_eq!(in_field(&h, cx, &question).0, typed, "{leaves}");
    }
    assert_eq!(active(&h, cx), tab);
}

#[gpui_kit::test]
async fn who_asks_about_a_selection_types_the_question_though_find_is_open(
    cx: &mut TestAppContext,
) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 1200., 800.);
    let talk = talk(&h, cx, ProviderId::Local);
    let page = document(&h, cx, &server, "/hats", &["A felt hat"]).await;
    // With the button and with the command, with a conversation beside the page and with none.
    for (n, by) in ["button", "command", "new"].into_iter().enumerate() {
        if by == "new" {
            stage(&h, cx, StageMove::Close(talk));
        }
        select(&h, cx, page, ["felt", "felt hat", "A felt"][n]);
        h.press(cx, "secondary-f", 1);
        h.types(cx, "a");
        match by {
            "command" => act(&h, cx, Box::new(AskSelection)),
            _ => click_row(&h, cx, page, "offer-ask"),
        }
        let there = active(&h, cx);
        assert_eq!(there == talk, by != "new", "{by}");
        assert!(waits(&h, cx, there).is_some(), "{by}");
        h.types(cx, "Why? ");
        let field = field_with_focus(&h, cx);
        assert!(in_field(&h, cx, &field).0.ends_with("Why? "), "{by}");
        // Find is as it was.
        assert_eq!(query(&h, cx).as_deref(), Some("a"), "{by}");
        h.press(cx, "secondary-f", 1);
        h.press(cx, "escape", 1);
        stage(&h, cx, StageMove::Focus(page));
    }
}

#[gpui_kit::test]
async fn another_conversation_has_the_caret_though_find_is_open(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 1200., 800.);
    let bank = document(&h, cx, &server, "/bank", &["Balance 4711 EUR"]).await;
    let first = talk(&h, cx, ProviderId::ChatGpt);
    asks(&h, cx, &service, first, "How much?", "4711 EUR.").await;
    stage(&h, cx, StageMove::ToggleLock(bank));
    h.press(cx, "secondary-f", 1);
    click_row(&h, cx, first, "start-another");
    assert_ne!(active(&h, cx), first);
    h.types(cx, "And now?");
    let field = field_with_focus(&h, cx);
    assert_eq!(in_field(&h, cx, &field).0, "And now?");
    assert_eq!(query(&h, cx).as_deref(), Some(""));
}

#[gpui_kit::test]
async fn a_conversation_that_gets_less_room_after_its_answer_stays_where_it_is(
    cx: &mut TestAppContext,
) {
    use ProviderId::Local;
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 1000., 900.);
    let tab = answers(&h, cx, &service, Local, "Hello?", &paragraphs(0..7)).await;
    asks(&h, cx, &service, tab, "And?", &paragraphs(20..24)).await;
    // All of it just fits, so that the last question cannot be at the top. The user reads from there.
    let top = ScrollAnchor::default();
    assert_eq!(place_in(&h, cx, tab), top);
    let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
    let text = view.read_with(cx, |d, _| d.flow().content_height().to_px());
    let page = in_square(&h, cx, tab, |s, _| s.find("page").bounds());
    let height = 900. - (f32::from(page.size.height) - text) + 4.;
    resize(&h, cx, 1000., height);
    assert_eq!(place_in(&h, cx, tab), top);
    // There is less room by what they type, for the window is lower, and for the devtools.
    for _ in 0..5 {
        h.types(cx, "a");
        h.press(cx, "shift-enter", 1);
        assert_eq!(place_in(&h, cx, tab), top, "what is typed");
    }
    resize(&h, cx, 1000., height - 200.);
    assert_eq!(place_in(&h, cx, tab), top, "a lower window");
    h.press(cx, "secondary-alt-i", 1);
    assert_eq!(place_in(&h, cx, tab), top, "the devtools");
}

/// Checks of each chip in the square of `tab` that nothing in it is beside it, nor cut to nothing but for a title
/// beside which the browser says something. Returns what each is, for who sees it, from left to right.
fn chips_in_place(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Vec<String> {
    drawn(h, cx);
    let squares = on_screen(h, cx).into_iter().filter(|square| *square != tab);
    let ids = squares.map(|square| ElementId::from(("chip", square)));
    let ids: Vec<_> = [ElementId::from("chip-passage")]
        .into_iter()
        .chain(ids)
        .collect();
    in_square(h, cx, tab, |s, _| {
        let there: Vec<_> = ids
            .iter()
            .filter(|id| s.try_find((*id).clone()).is_some())
            .collect();
        let chip = |id: &ElementId| {
            let all = s.find(id.clone()).bounds();
            let within = s.within(id.clone());
            let mut says = Vec::new();
            let says_more = within.try_find("chip-state").is_some();
            for (part, least) in [
                ("chip-service", 20.),
                // It gives way to what the browser says beside it.
                ("chip-title", if says_more { 0. } else { 30. }),
                ("chip-state", 30.),
            ] {
                let Some(part) = within.try_find(part) else {
                    continue;
                };
                let (at, text) = (part.bounds(), part.label().unwrap_or_default());
                assert!(
                    all.left() <= at.left() && at.right() <= all.right(),
                    "“{text}” is at {at:?} of {all:?}"
                );
                let least = px(least).min(px(text.chars().count() as f32 * 4.));
                assert!(at.size.width >= least, "“{text}” is at {at:?} of {all:?}");
                says.push(text.trim_end().to_owned());
            }
            says.join(" ")
        };
        there.into_iter().map(chip).collect()
    })
}

#[gpui_kit::test]
async fn what_a_chip_says_stays_in_it_however_narrow_the_square_is(cx: &mut TestAppContext) {
    use ProviderId::{ChatGpt, Local};
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 1400., 900.);
    let hats = document(
        &h,
        cx,
        &server,
        "/hats",
        &["A felt hat keeps the rain out."],
    )
    .await;
    // Both were told of the page, which is off limits after that.
    let one = talk(&h, cx, ChatGpt);
    asks(&h, cx, &service, one, "Which hats are there?", "Felt ones.").await;
    let other = talk(&h, cx, Local);
    asks(&h, cx, &service, other, "And which shoes?", "None.").await;
    select(&h, cx, hats, "A felt hat keeps the rain");
    click_row(&h, cx, hats, "offer-ask");
    stage(&h, cx, StageMove::ToggleLock(hats));
    let asked = active(&h, cx);
    assert_eq!(on_screen(&h, cx).len(), 3);
    let locked = |by: &str| format!("hats locked, but {by} has it");
    for width in [1400., 1000., 800., 660.] {
        resize(&h, cx, width, 900.);
        let there = on_screen(&h, cx);
        for (tab, by) in [(one, "ChatGPT"), (other, "Local")] {
            if !there.contains(&tab) {
                continue;
            }
            let chips = chips_in_place(&h, cx, tab);
            assert_eq!(
                chips.len(),
                there.len() - 1 + usize::from(tab == asked),
                "{width}: {chips:?}"
            );
            if there.contains(&hats) {
                assert!(chips.contains(&locked(by)), "{width}: {chips:?}");
            }
        }
    }
    assert!(on_screen(&h, cx).contains(&one));
}

/// The host in it gives way to what the browser says, for that is what the user has to know.
#[gpui_kit::test]
async fn what_the_browser_says_in_a_chip_is_whole_beside_a_long_host(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 1400., 900.);
    let far = "https://a-long-name-of-a-host.test";
    let page = document(&h, cx, &server, "/hats", &["A felt hat."]).await;
    let mut wide = Vec::new();
    for origin in [ORIGIN, far] {
        server.answer_url(
            &format!("{origin}/hats"),
            lines("/hats", &["A felt hat."], &[]),
        );
        h.update(cx, |w, cx| w.open_address(origin, "/hats", cx));
        h.ready(cx).await;
        let tab = talk(&h, cx, ProviderId::ChatGpt);
        asks(&h, cx, &service, tab, "Which hats are there?", "Felt ones.").await;
        stage(&h, cx, StageMove::ToggleLock(page));
        drawn(&h, cx);
        wide.push(in_square(&h, cx, tab, |s, _| {
            let state = s.within(("chip", page)).find("chip-state");
            assert_eq!(state.label(), Some("locked, but ChatGPT has it"));
            state.bounds().size.width
        }));
        stage(&h, cx, StageMove::Close(tab));
        stage(&h, cx, StageMove::ToggleLock(page));
        assert_eq!(active(&h, cx), page);
    }
    assert_eq!(wide[0], wide[1]);
}

#[gpui_kit::test]
async fn squares_that_were_asked_the_same_are_told_apart(cx: &mut TestAppContext) {
    use ProviderId::{ChatGpt, Claude, Local};
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_away(cx, &server, &service);
    resize(&h, cx, 1600., 900.);
    for _ in 0..3 {
        service.says(500, "{}");
    }
    launch(&h, cx, TIDE, &[Claude, ChatGpt, Local]);
    drawn(&h, cx);
    let squares = on_screen(&h, cx);
    let says = |by: &str| format!("{by}: {TIDE}");
    let beside = |n: usize| {
        ["Claude", "ChatGPT", "Local"]
            .into_iter()
            .enumerate()
            .filter(move |(at, _)| *at != n)
    };
    for (n, tab) in squares.iter().enumerate() {
        let named: Vec<_> = beside(n).map(|(_, by)| says(by)).collect();
        assert_eq!(chips_in_place(&h, cx, *tab), named);
        for (at, by) in beside(n) {
            let label = chip(&h, cx, *tab, squares[at]).unwrap();
            assert!(label.ends_with(&format!(": {}", says(by))), "{label}");
        }
    }
    // Also where a page is beside them and a passage of it waits, and all that has little room.
    let hats = document(
        &h,
        cx,
        &server,
        "/hats",
        &["A felt hat keeps the rain out."],
    )
    .await;
    select(&h, cx, hats, "A felt hat keeps the rain");
    click_row(&h, cx, hats, "offer-ask");
    let asked = active(&h, cx);
    resize(&h, cx, 800., 900.);
    assert_eq!(on_screen(&h, cx).len(), 4);
    assert_eq!(chips_in_place(&h, cx, asked).len(), 4);
    resize(&h, cx, 1600., 900.);
    // The passage waits in the first of them.
    assert_eq!(asked, squares[0]);
    for tab in [hats, asked] {
        stage(&h, cx, StageMove::Close(tab));
    }
    // Two of one service have the numbers there and above that the comparison calls them by.
    service.says(500, "{}");
    launch(&h, cx, TIDE, &[Local]);
    drawn(&h, cx);
    let mut both = on_screen(&h, cx);
    both.retain(|tab| *tab != squares[1]);
    let (one, two) = (both[0], both[1]);
    assert_eq!(
        chips_in_place(&h, cx, squares[1]),
        ["Local 1", "Local 2"].map(says)
    );
    let badge =
        |h: &Harness, cx: &mut TestAppContext, tab| label(h, cx, tab, "engine-badge").unwrap();
    assert!(badge(&h, cx, one).contains("Local 1"));
    assert!(badge(&h, cx, two).contains("Local 2"));
    assert!(!badge(&h, cx, squares[1]).contains('1'));
    // Alone again it has none.
    stage(&h, cx, StageMove::Close(one));
    assert!(!badge(&h, cx, two).contains('2'));
    assert_eq!(chips_in_place(&h, cx, squares[1]), [says("Local")]);
    // One that was asked nothing yet is called by its service, once.
    let empty = talk(&h, cx, Claude);
    let label = chip(&h, cx, squares[1], empty).unwrap();
    assert!(label.ends_with(": Claude"), "{label}");
    assert_eq!(label.matches("Claude").count(), 1, "{label}");
}

/// Also where several questions were each asked in two squares, and the answers to one of them are compared.
#[gpui_kit::test]
async fn a_badge_says_what_the_chips_of_its_square_do(cx: &mut TestAppContext) {
    use ProviderId::{ChatGpt, Local};
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_away(cx, &server, &service);
    resize(&h, cx, 1600., 900.);
    let mut squares = Vec::new();
    for (id, question) in [(ChatGpt, "One?"), (Local, "Two?")] {
        for _ in 0..2 {
            service.says(500, "{}");
            launch(&h, cx, question, &[id]);
            squares.push(active(&h, cx));
        }
    }
    assert_eq!(on_screen(&h, cx).len(), 4);
    for (n, by) in ["ChatGPT 1", "ChatGPT 2", "Local 1", "Local 2"]
        .into_iter()
        .enumerate()
    {
        let (tab, reader) = (squares[n], squares[(n + 1) % 4]);
        let chip = chip(&h, cx, reader, tab).unwrap();
        assert!(chip.contains(&format!(": {by}: ")), "{chip}");
        let badge = label(&h, cx, tab, "engine-badge").unwrap();
        assert!(badge.contains(by), "{badge}");
        click_row(&h, cx, tab, "engine-badge");
        let about = h.frame(cx, |w, _| w.find("engine-info").label().map(str::to_owned));
        assert!(about.as_ref().unwrap().contains(by), "{about:?}");
        h.press(cx, "escape", 1);
        // The developer tools are about the active square, and say why an answer did not come.
        stage(&h, cx, StageMove::Focus(tab));
        h.press(cx, "secondary-alt-i", 1);
        let about = h.frame(cx, |w, _| {
            w.find("devtools-host").label().map(str::to_owned)
        });
        assert_eq!(about, Some(format!("Conversation with {by}")));
        h.press(cx, "secondary-alt-i", 1);
    }
}

/// A network whose answers have `left` parts, each of them `part` and all there at once, and no end. It counts
/// how many are taken one after the other in one of the `turns` of the window's thread.
#[derive(Clone)]
struct AtOnce {
    part: &'static str,
    left: Rc<Cell<usize>>,
    turns: Rc<Cell<usize>>,
    /// In which turn the last one was taken, how many were by then, and the most in any.
    taken: Rc<Cell<(usize, usize, usize)>>,
}

impl Stream for AtOnce {
    type Item = Result<Vec<u8>, FetchError>;

    fn poll_next(self: Pin<&mut Self>, _: &mut std::task::Context<'_>) -> Poll<Option<Self::Item>> {
        if self.left.get() == 0 {
            return Poll::Pending;
        }
        self.left.set(self.left.get() - 1);
        let ((turn, count, most), now) = (self.taken.get(), self.turns.get());
        let count = if turn == now { count + 1 } else { 1 };
        self.taken.set((now, count, most.max(count)));
        Poll::Ready(Some(Ok(self.part.into())))
    }
}

impl Fetcher for AtOnce {
    fn fetch(&self, request: transport::Request) -> LocalFuture<Result<Response, FetchError>> {
        Box::pin(std::future::ready(Ok(Response {
            reused: None,
            url: request.url,
            status: 200,
            headers: Vec::new(),
            body: Box::pin(self.clone()),
        })))
    }
}

#[gpui_kit::test]
async fn an_answer_leaves_the_window_its_turns_whatever_its_parts_say(cx: &mut TestAppContext) {
    for part in [
        "data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{}}]}\n\n",
        ": still thinking\n\n",
    ] {
        let net = AtOnce {
            part,
            left: Rc::new(Cell::new(500)),
            turns: Rc::default(),
            taken: Rc::default(),
        };
        let (registry, network) = (Service::start().registry(), Rc::new(net.clone()));
        let with = move |w: BrowserWindow, _| {
            let w = w.with_services(registry, Rc::new(Keys));
            w.with_ai_network(network)
        };
        let pages = Rc::new(scripted::Server::default());
        let h = open_made(cx, pages, RuntimeLimits::DEFAULT, |rt| rt, with);
        // What else waits for its turn there, each time.
        let (turns, left) = (net.turns.clone(), net.left.clone());
        let other = h.update(cx, |_, cx| {
            cx.spawn(async move |_, _| {
                while left.get() > 0 {
                    turns.set(turns.get() + 1);
                    rweb_runtime::tab::yield_now().await;
                }
            })
        });
        launch(&h, cx, "When?", &[ProviderId::Local]);
        cx.run_until_parked();
        drop(other);
        assert_eq!(net.left.get(), 0);
        let (_, _, most) = net.taken.get();
        assert!(most <= 2, "{most} of “{part}” in one turn");
    }
}

#[gpui_kit::test]
async fn what_is_selected_is_asked_about_as_of_no_page_that_came_since(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    let talk = talk(&h, cx, ProviderId::Local);
    let hats = document(
        &h,
        cx,
        &server,
        "/hats",
        &["A felt hat keeps the rain out."],
    )
    .await;
    server.answer("/bank", lines("/bank", &["Balance 4711 EUR"], &[]));
    select(&h, cx, hats, "felt hat");
    assert_eq!(commands_offered(&h, cx), [true, true]);
    // Another page is there, and no frame has drawn it yet: its document still has the selection.
    let view = h.view.clone();
    let asked = cx.update_window(h.window, |_, window, cx| {
        view.update(cx, |w, cx| {
            let nav = w.active_mut().follow_link("/bank").unwrap();
            let (mut load, mut noop) = (nav.future, std::task::Context::from_waker(Waker::noop()));
            let mut parts = (0..100).map(|_| load.as_mut().poll(&mut noop));
            let loaded = parts.find_map(|part| match part {
                Poll::Ready(loaded) => Some(loaded),
                Poll::Pending => None,
            });
            drop(parts);
            let over = w.active_mut();
            let _ = over.finished(nav.generation, loaded.expect("the page"));
            let drawn = w.document_of(hats).unwrap().read(cx).selected_text();
            assert_eq!(drawn, "felt hat");
            let offered = ["Ask About the Selection…", "Search for the Selection"];
            let is_offered = |title| (super::commands::called(title).offered)(w, window, cx);
            assert!(!offered.into_iter().any(is_offered));
            w.ask_selection(cx);
            w.search_selection(cx);
        });
    });
    asked.expect("the window is open");
    drawn(&h, cx);
    assert_eq!(
        (active(&h, cx), path(&h, cx, hats)),
        (hats, "/bank".to_owned())
    );
    assert_eq!(waits(&h, cx, talk), None);
    assert_eq!(on_screen(&h, cx).len(), 2);
}

#[gpui_kit::test]
async fn without_a_network_for_it_the_square_says_so(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let registry = Service::start().registry();
    let with = move |w: BrowserWindow, _| {
        let w = w.with_services(registry, Rc::new(Keys));
        w.without_ai_network("no thread")
    };
    let pages = Rc::new(server.clone());
    let h = open_made(cx, pages, RuntimeLimits::DEFAULT, |rt| rt, with);
    launch(&h, cx, "When?", &[ProviderId::Local]);
    let tab = active(&h, cx);
    stands(&h, cx, tab, Standing::NoConnection).await;
    assert!(!h.update(cx, |w, _| w.has_asked()));
    // It takes another question, which fares the same.
    ask(&h, cx, "And now?");
    stands(&h, cx, tab, Standing::NoConnection).await;
    assert!(said(&h, cx, tab).contains("And now?"));
}

#[gpui_kit::test]
async fn the_buttons_for_a_selection_lie_over_none_of_its_lines(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 800., 900.);
    let long = format!("First {}and the last.", "of all of these words ".repeat(20));
    let says = ["Above.", "Above.", "Above.", &long, "Below."];
    let page = document(&h, cx, &server, "/hats", &says).await;
    let first = words(&h, cx, page, "First");
    let last = words(&h, cx, page, "the last");
    assert!(
        last.top() > first.bottom() + first.size.height * 2.,
        "{first:?} {last:?}"
    );
    // Down and up again.
    for (from, to) in [(first, last), (last, first)] {
        mouse(&h, cx, from.center(), MouseButton::Left, true);
        drag_to(&h, cx, to.center());
        mouse(&h, cx, to.center(), MouseButton::Left, false);
        let row = in_square(&h, cx, page, |s, _| s.find("offer").bounds());
        assert!(row.bottom() <= first.top(), "{row:?} is over {first:?}");
        let below = words(&h, cx, page, "Below.").center();
        press_at(&h, cx, below);
        assert_eq!(offered(&h, cx, page), [""; 0]);
    }
}

/// It is about the words, so their beginning is there to be read beside the longest host. That is whole as long
/// as the words have more room than for that.
#[gpui_kit::test]
async fn the_chip_of_a_passage_names_its_host_however_narrow_the_square_is(
    cx: &mut TestAppContext,
) {
    let hat = "A felt hat keeps the rain out, and the sun, and all that falls from trees.";
    for origin in [ORIGIN, "https://a-long-name-of-a-host.test"] {
        let host = origin.split_once("://").unwrap().1.to_owned();
        let mut whole = px(0.);
        for selected in ["felt hat", hat] {
            let (service, server) = (Service::start(), scripted::Server::default());
            let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
            resize(&h, cx, 1200., 900.);
            server.answer_url(&format!("{origin}/hats"), lines("/hats", &[hat], &[]));
            h.update(cx, |w, cx| w.open_address(origin, "/hats", cx));
            h.ready(cx).await;
            let page = active(&h, cx);
            select(&h, cx, page, selected);
            click_row(&h, cx, page, "offer-ask");
            let talk = active(&h, cx);
            for width in [1200., 800., 660., 500.] {
                resize(&h, cx, width, 900.);
                let case = format!("{host}, {selected}, {width}");
                let (says, wide, words) = in_square(&h, cx, talk, |s, _| {
                    let chip = s.within("chip-passage");
                    let (of, words) = (chip.find("chip-host"), chip.find("chip-title"));
                    let says = of.label().map(str::to_owned);
                    let wide = |bounds: Bounds<Pixels>| bounds.size.width;
                    (says, wide(of.bounds()), wide(words.bounds()))
                });
                assert_eq!(says.as_deref(), Some(&*host));
                assert!(wide > px(40.), "{case}: {wide:?}");
                assert!(waits(&h, cx, talk).unwrap().contains(&host));
                if selected == hat {
                    assert!(words >= px(79.), "{case}: {words:?}");
                    let is_whole = (wide - whole).abs() < px(1.);
                    assert!(is_whole || words < px(81.), "{case}: {wide:?} of {whole:?}");
                } else if width == 1200. {
                    whole = wide;
                }
            }
        }
    }
}

// --- Where it meets the rest of the window -----------------------------------------------------------

/// Taking a passage out brings the chip of the first page to where it was. The second click of a double click
/// does nothing there, whether the page goes along or not, and two on one chip leave it as it was.
#[gpui_kit::test]
async fn a_double_click_on_a_passage_picks_no_page(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_away(cx, &server, &service);
    resize(&h, cx, 1400., 900.);
    let says = ["Above.", "A felt hat keeps the rain out.", "It costs 4711."];
    let page = document(&h, cx, &server, "/hats", &says).await;
    let tab = talk(&h, cx, ProviderId::ChatGpt);
    let is_off = |h: &Harness, cx: &mut TestAppContext| {
        let says = chip(h, cx, tab, page).expect("a chip");
        says.starts_with("Does not go along")
    };
    select(&h, cx, page, "A felt hat");
    click_row(&h, cx, page, "offer-ask");
    assert!(waits(&h, cx, tab).is_some() && is_off(&h, cx));
    let of_passage = in_square(&h, cx, tab, |s, _| s.find("chip-passage").bounds());
    let at = point(of_passage.left() + px(20.), of_passage.center().y);
    // Nor does the second click of one that began on what was there before it take it out.
    h.frame(cx, |w, cx| click_at(w, at, 2, cx));
    assert!(waits(&h, cx, tab).is_some());
    // The start of it shows, however much is beside it.
    let (text, host) = in_square(&h, cx, tab, |s, _| {
        let chip = s.within("chip-passage");
        let part = |id: &'static str| chip.find(id).bounds().size.width;
        (part("chip-title"), part("chip-host"))
    });
    assert!(text > px(60.) && host > px(40.), "{text:?} {host:?}");
    double_click_at(&h, cx, at);
    assert_eq!(waits(&h, cx, tab), None);
    let of_page = in_square(&h, cx, tab, |s, _| s.find(("chip", page)).bounds());
    assert!(of_page.contains(&at), "it is where the other one was");
    assert!(is_off(&h, cx));
    double_click_at(&h, cx, at);
    assert!(is_off(&h, cx), "on and off again");
    click_chip(&h, cx, tab, page);
    assert!(!is_off(&h, cx));
    // One that goes along goes on doing so; so it does with a service on this computer, which had it unasked.
    for id in [ProviderId::ChatGpt, ProviderId::Local] {
        let tab = match id {
            ProviderId::Local => {
                stage(&h, cx, StageMove::Close(tab));
                talk(&h, cx, id)
            }
            _ => tab,
        };
        let goes = |h: &Harness, cx: &mut TestAppContext| {
            chip(h, cx, tab, page).unwrap().starts_with("Goes along")
        };
        select(&h, cx, page, "A felt hat");
        click_row(&h, cx, page, "offer-ask");
        assert!(waits(&h, cx, tab).is_some() && goes(&h, cx), "{id:?}");
        let of_passage = in_square(&h, cx, tab, |s, _| s.find("chip-passage").bounds());
        let at = point(of_passage.left() + px(20.), of_passage.center().y);
        double_click_at(&h, cx, at);
        assert_eq!(waits(&h, cx, tab), None);
        let of_page = in_square(&h, cx, tab, |s, _| s.find(("chip", page)).bounds());
        assert!(of_page.contains(&at) && goes(&h, cx), "{id:?}");
        // Two on that one: the second does nothing, for by then it is off.
        double_click_at(&h, cx, at);
        assert!(!goes(&h, cx), "{id:?}");
        // One that was pressed before is no other one: the second click of two whose first was on something
        // else does not take it out.
        click_chip(&h, cx, tab, page);
        assert!(goes(&h, cx), "{id:?}");
        click_row(&h, cx, tab, "question");
        h.frame(cx, |w, cx| click_at(w, at, 2, cx));
        assert!(goes(&h, cx), "{id:?}");
        h.frame(cx, |w, cx| click_at(w, at, 1, cx));
        assert!(!goes(&h, cx), "{id:?}");
    }
}

/// Square `tab` lies on paper in both looks, and the words below its conversation are of the chrome.
#[gpui_kit::test]
async fn what_is_below_a_conversation_is_on_the_ground_of_the_chrome(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    document(&h, cx, &server, "/hats", &["A felt hat"]).await;
    let tab = talk(&h, cx, ProviderId::Local);
    for (look, is_dark) in [(Look::Dark, true), (Look::Light, false)] {
        h.update(cx, |w, cx| w.set_look(look, cx));
        for alone in [false, true] {
            if h.update(cx, |w, _| w.tabs().desks().on_screen().len() > 1) == alone {
                stage(&h, cx, StageMove::Solo(tab));
            }
            let at = in_square(&h, cx, tab, |s, _| s.find("question-goes").bounds());
            let ground = h.frame(cx, |w, _| {
                let at = at.center().scale(w.scale_factor());
                let quads = w.painted_quads().into_iter();
                let there = quads.filter(|quad| quad.bounds.contains(&at));
                let mut solid = there.filter_map(|quad| quad.background.as_solid());
                solid.rfind(|color| color.a == 1.).expect("a ground")
            });
            assert_eq!(
                ground.l < 0.5,
                is_dark,
                "{look:?}, alone: {alone}, {ground:?}"
            );
        }
    }
}

/// Several services that were asked the same have conversations of one title. A chip says whose it is, and so
/// does the line on what a service has.
#[gpui_kit::test]
async fn a_chip_says_whose_conversation_it_is(cx: &mut TestAppContext) {
    use ProviderId::{ChatGpt, Local};
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_away(cx, &server, &service);
    resize(&h, cx, 1400., 900.);
    let mut tabs = Vec::new();
    for id in [ChatGpt, ChatGpt, Local] {
        tabs.push(answers(&h, cx, &service, id, TIDE, "At noon.").await);
    }
    let [one, two, local] = tabs[..] else {
        unreachable!()
    };
    let named = |who: &str| Some(format!("Goes along: {who}: {TIDE}"));
    assert_eq!(chip(&h, cx, local, one), named("ChatGPT 1"));
    assert_eq!(chip(&h, cx, local, two), named("ChatGPT 2"));
    let of_local = chip(&h, cx, one, local).unwrap();
    assert!(
        of_local.ends_with(&format!(": Local: {TIDE}")),
        "{of_local}"
    );
    // The name is there whole where the title is cut.
    resize(&h, cx, 760., 600.);
    let (name, title) = in_square(&h, cx, local, |s, _| {
        let chip = s.within(("chip", one));
        let name = chip.find("chip-service");
        (
            name.label().map(str::to_owned),
            chip.find("chip-title").bounds(),
        )
    });
    assert_eq!(name.as_deref(), Some("ChatGPT 1: "));
    assert!(title.size.width > px(0.));
    // One that was asked something else has no number.
    let other = answers(&h, cx, &service, ChatGpt, "Where?", "There.").await;
    let says = chip(&h, cx, local, other).unwrap();
    assert!(says.ends_with(": ChatGPT: Where?"), "{says}");
    // Of two that it has and gets no more, each is named.
    asks(&h, cx, &service, local, "Who is right?", "Both.").await;
    for tab in [one, two] {
        stage(
            &h,
            cx,
            StageMove::ToggleContext {
                reader: local,
                square: tab,
            },
        );
    }
    let had = label(&h, cx, local, "question-had").unwrap();
    let says = format!(
        "Local has 2 conversations “{TIDE}” with ChatGPT from before, and gets them again."
    );
    assert_eq!(had, says);
}

/// Where the chips have no room side by side they are scrolled: what says whose one is, and why it does not
/// go, is on no other one.
#[gpui_kit::test]
async fn no_chip_writes_over_another(cx: &mut TestAppContext) {
    use ProviderId::{ChatGpt, Claude};
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_away(cx, &server, &service);
    resize(&h, cx, 1400., 900.);
    let page = document(
        &h,
        cx,
        &server,
        "/hats",
        &["A felt hat keeps the rain out."],
    )
    .await;
    let long = "When is high tide at the pier where the boats are in the summer?";
    let mut tabs = Vec::new();
    for _ in 0..2 {
        let tab = talk(&h, cx, ChatGpt);
        click_chip(&h, cx, tab, page);
        asks(&h, cx, &service, tab, long, "At noon.").await;
        tabs.push(tab);
    }
    let claude = talk(&h, cx, Claude);
    let mut reader = claude;
    let (mut cut, mut states) = (0, Vec::new());
    for with_passage in [false, true] {
        if with_passage {
            select(&h, cx, page, "A felt hat");
            click_row(&h, cx, page, "offer-ask");
            reader = active(&h, cx);
            assert!(waits(&h, cx, reader).is_some());
        }
        let others = [tabs[0], tabs[1], claude].into_iter();
        let mut chips: Vec<ElementId> = with_passage
            .then(|| "chip-passage".into())
            .into_iter()
            .collect();
        chips.extend(
            others
                .filter(|tab| *tab != reader)
                .map(|tab| ("chip", tab).into()),
        );
        for width in (760..=1400).step_by(80) {
            resize(&h, cx, width as f32, 700.);
            in_square(&h, cx, reader, |s, _| {
                let row = s.find("chips").bounds();
                let mut end = row.left();
                for id in &chips {
                    let all = s.find(id.clone()).bounds();
                    let case = format!("{width}, {id:?}: {all:?}");
                    let chip = s.within(id.clone());
                    let part = |id: &'static str| Some(chip.try_find(id)?.bounds());
                    let mut last = all.left();
                    for part in ["chip-service", "chip-title", "chip-state"].map(part) {
                        let Some(part) = part else { continue };
                        assert!(part.left() >= last, "{case}: {part:?}");
                        last = part.right();
                    }
                    assert!(last <= all.right(), "{case}: {last:?}");
                    // How it begins is what the chip of a passage is about.
                    if *id == ElementId::from("chip-passage") {
                        let text = part("chip-title").map(|text| text.size.width);
                        assert!(text > Some(px(60.)), "{case}: {text:?}");
                    }
                    assert!(all.left() >= end, "{case}: {end:?}");
                    end = all.right();
                    // What the browser says is cut only where there is no title left beside it.
                    if let Some((title, state)) = part("chip-title").zip(part("chip-state")) {
                        let says = chip
                            .find("chip-state")
                            .label()
                            .unwrap_or_default()
                            .to_owned();
                        states.push((title.size.width > px(0.), says, state.size.width));
                    }
                }
                cut += usize::from(end > row.right());
            });
        }
    }
    let mut cut_ones = 0;
    for (has_title, says, wide) in &states {
        let alike = states.iter().filter(|(_, other, _)| other == says);
        let widest = alike.map(|(.., wide)| *wide).fold(px(0.), Pixels::max);
        assert!(
            !has_title || *wide == widest,
            "{says}: {wide:?}, not {widest:?}"
        );
        cut_ones += usize::from(*wide < widest);
    }
    assert!((1..states.len()).contains(&cut_ones), "{states:?}");
    assert!(cut > 2, "{cut}: there was room for all of them");
}

/// The lines below the field have the height they had only while the pointer is there: a conversation that
/// leaves the stage says all there is to say when it is back.
#[gpui_kit::test]
async fn what_is_below_a_conversation_has_its_room_again_on_the_stage(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_away(cx, &server, &service);
    resize(&h, cx, 1400., 900.);
    let page = document(&h, cx, &server, "/hats", &["A felt hat"]).await;
    let tab = talk(&h, cx, ProviderId::ChatGpt);
    click_chip(&h, cx, tab, page);
    asks(&h, cx, &service, tab, "When?", "At noon.").await;
    let ways: [(&str, StageMove, StageMove); 2] = [
        (
            "the bar",
            StageMove::DockToBar(tab),
            StageMove::BringBack(tab),
        ),
        ("a desk", StageMove::SwitchDesk(1), StageMove::SwitchDesk(0)),
    ];
    for (what, there, back) in ways {
        resize(&h, cx, 1400., 900.);
        // It goes along again before that, so that the press takes it out.
        if !chip(&h, cx, tab, page).unwrap().starts_with("Goes along") {
            click_chip(&h, cx, tab, page);
            passes(&h, cx, point(px(2.), px(2.)));
        }
        let at = in_square(&h, cx, tab, |s, _| s.find(("chip", page)).bounds()).center();
        passes(&h, cx, at);
        h.frame(cx, |w, cx| click_at(w, at, 1, cx));
        stage(&h, cx, there);
        resize(&h, cx, 760., 600.);
        stage(&h, cx, back);
        assert_eq!(on_screen(&h, cx).len(), 2, "{what}");
        for id in ["question-goes", "question-had"] {
            assert!(shows_whole(&h, cx, tab, id), "{what}: {id}");
        }
    }
}

/// Who asks about what is selected goes on in the field of the conversation, wherever the keyboard was: in
/// find, which stays open, or in an address that is half typed there.
#[gpui_kit::test]
async fn who_asks_about_a_selection_types_the_question_next(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 1400., 900.);
    let page = document(
        &h,
        cx,
        &server,
        "/hats",
        &["A felt hat keeps the rain out."],
    )
    .await;
    let mut talk = None;
    for with_key in [false, true] {
        for address in [false, true] {
            let case = format!("{with_key}, {address}");
            stage(&h, cx, StageMove::Focus(page));
            // A press of the pointer ends the typing of an address, and so would this one.
            select(&h, cx, page, "A felt hat");
            if let Some(talk) = talk.filter(|_| address) {
                stage(&h, cx, StageMove::Focus(talk));
                h.press(cx, "secondary-l", 1);
                h.types(cx, "ha");
                h.press(cx, "secondary-alt-left", 1);
                assert_eq!(active(&h, cx), page, "{case}");
            }
            if !address {
                h.press(cx, "secondary-f", 1);
                assert_eq!(query(&h, cx).as_deref(), Some(""), "{case}");
            }
            match with_key {
                true => act(&h, cx, Box::new(AskSelection)),
                false => click_row(&h, cx, page, "offer-ask"),
            }
            rest(&h, cx);
            let to = active(&h, cx);
            assert_eq!(*talk.get_or_insert(to), to, "{case}");
            h.types(cx, "Why?");
            let field = field_with_focus(&h, cx);
            assert!(in_field(&h, cx, &field).0.ends_with("Why?"), "{case}");
            click_row(&h, cx, to, "question");
            assert_eq!(field_with_focus(&h, cx), field, "{case}");
            let types = h.update(cx, |w, _| w.tabs().tab(to).unwrap().typing().is_text());
            assert!(!types, "{case}");
            if !address {
                assert_eq!(query(&h, cx).as_deref(), Some(""), "{case}");
                // It is the user's own word that has them there: find has them back when they ask for it.
                h.press(cx, "secondary-f", 1);
                h.press(cx, "escape", 1);
            }
        }
    }
}

/// A result that opens where the address of another is half typed ends that: the user had that square go.
#[gpui_kit::test]
async fn a_result_takes_the_place_of_what_was_typed_over_the_last_one(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let [one, two] = ["one", "two"].map(|n| format!("https://found.test/{n}"));
    for (to, says) in [(&one, "The first result"), (&two, "The second result")] {
        let path = to.trim_start_matches("https://found.test");
        server.answer_url(to, lines(path, &[says], &[]));
    }
    server.answer_url(
        &format!("{}/find?q=tides", service.origin),
        lines("/find?q=tides", &["Looked for tides"], &[&one, &two]),
    );
    launch(&h, cx, "tides", &[ProviderId::Custom]);
    let search = active(&h, cx);
    shows(&h, cx, search, "Looked for tides").await;
    let at = words(&h, cx, search, &one).center();
    press_at(&h, cx, at);
    let result = on_screen(&h, cx)[1];
    shows(&h, cx, result, "The first result").await;
    stage(&h, cx, StageMove::Focus(result));
    h.press(cx, "secondary-l", 1);
    h.types(cx, "ab");
    h.press(cx, "secondary-alt-left", 1);
    assert_eq!(active(&h, cx), search);
    let types = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, _| w.tabs().tab(result).unwrap().typing().is_text())
    };
    assert!(types(&h, cx), "it is there while they are elsewhere");
    h.press(cx, "tab", 2);
    h.press(cx, "enter", 1);
    shows(&h, cx, result, "The second result").await;
    assert!(!types(&h, cx));
    assert_eq!(path(&h, cx, result), "/two");
}

/// What a press on a chip changes is said below the field, and takes no room that was the chip's.
#[gpui_kit::test]
async fn a_chip_stays_under_the_pointer_that_presses_it(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_away(cx, &server, &service);
    let page = document(&h, cx, &server, "/hats", &["A felt hat"]).await;
    let tab = talk(&h, cx, ProviderId::ChatGpt);
    asks(&h, cx, &service, tab, "When?", "At noon.").await;
    let place = |h: &Harness, cx: &mut TestAppContext| {
        in_square(h, cx, tab, |s, _| s.find(("chip", page)).bounds())
    };
    for has_it in [false, true] {
        for (width, height) in [(1400., 900.), (1000., 700.), (760., 600.)] {
            resize(&h, cx, width, height);
            let was = place(&h, cx);
            for press in 0..4 {
                h.frame(cx, |w, cx| click_at(w, was.center(), 1, cx));
                let is = place(&h, cx);
                assert_eq!(is.origin, was.origin, "{width}, {has_it}, {press}");
                // Who gets what is said at once.
                let says = goes(&h, cx, tab);
                let goes = chip(&h, cx, tab, page).unwrap().starts_with("Goes");
                assert_eq!(says.contains("1 square"), goes, "{says}");
                assert!(shows_whole(&h, cx, tab, "question-goes"));
            }
            // Nor does the field when they go to it from there.
            let field = |h: &Harness, cx: &mut TestAppContext| {
                in_square(h, cx, tab, |s, _| s.find("question").bounds())
            };
            let at = field(&h, cx);
            passes(&h, cx, at.center());
            assert_eq!(field(&h, cx), at);
            press_at(&h, cx, at.center());
            field_with_focus(&h, cx);
            // Once the pointer is elsewhere there is room for all there is to say.
            click_chip(&h, cx, tab, page);
            passes(&h, cx, point(px(2.), px(2.)));
            if has_it {
                assert!(shows_whole(&h, cx, tab, "question-had"), "{width}");
            }
            click_chip(&h, cx, tab, page);
            passes(&h, cx, point(px(2.), px(2.)));
        }
        if !has_it {
            click_chip(&h, cx, tab, page);
            asks(&h, cx, &service, tab, "And now?", "At six.").await;
        }
    }
}

/// Whether line `id` of the footer of `tab` shows whole. It shows whole or not at all.
fn shows_whole(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: &'static str) -> bool {
    let lines = in_square(h, cx, tab, |s, _| {
        let line = s.try_find(id).filter(|line| line.visible());
        line.map(|line| (line.bounds(), s.find("footer").bounds()))
    });
    let Some((line, room)) = lines else {
        return false;
    };
    let shown = line.intersect(&room);
    let shows = shown.size.width > px(0.) && shown.size.height > px(0.);
    assert!(!shows || shown == line, "{id} is cut: {line:?} in {room:?}");
    shows
}

/// In a low square the lines of the footer go one by one, the one on who gets what first, which is said beside
/// the field then, and the one that has a button last. The field is there in any.
#[gpui_kit::test]
async fn what_is_below_the_field_shows_whole_or_not_at_all(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    document(&h, cx, &server, "/hats", &["A felt hat"]).await;
    service.says(429, "{}");
    launch(&h, cx, "When?", &[ProviderId::Claude]);
    let tab = active(&h, cx);
    super::talk::stands(&h, cx, tab, Standing::Busy).await;
    let mut shown = Vec::new();
    for height in (150..=700).step_by(10) {
        resize(&h, cx, 1000., height as f32);
        let lines = ["question-goes", "answer-stands"];
        let lines = lines.map(|id| shows_whole(&h, cx, tab, id));
        let chips = shows_whole(&h, cx, tab, "chips");
        let (field, square) = in_square(&h, cx, tab, |s, _| {
            (s.find("question").bounds(), s.find("footer").bounds())
        });
        assert_eq!(field.intersect(&square), field, "{height}");
        let now = [lines[1], chips, lines[0]];
        assert!(now.is_sorted_by(|a, b| a >= b), "{height}: {now:?}");
        shown.push(now.iter().filter(|shows| **shows).count());
    }
    assert!(shown.is_sorted(), "{shown:?}");
    assert_eq!(shown.last(), Some(&3), "{shown:?}");
    assert!(shown[0] < 3, "{shown:?}");
}

/// Two that are asked the same bring the strip below the stage with them. The squares have their room above it
/// from the first frame on, and what goes to the bar for them flies there; so does one that is docked and
/// takes the strip away.
#[gpui_kit::test]
async fn the_strip_comes_and_goes_with_the_squares_that_move(cx: &mut TestAppContext) {
    use ProviderId::{ChatGpt, Local};
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    let one = document(&h, cx, &server, "/hats", &["A felt hat"]).await;
    let two = document(&h, cx, &server, "/coats", &["A long coat"]).await;
    let _parts = [service.answers(200), service.answers(200)];
    let Ok(ComposerInput::Launch(what)) = ComposerInput::parse(TIDE, &[Local, ChatGpt]) else {
        panic!("a question")
    };
    h.update(cx, |w, cx| w.launch(&what, Place::Beside, cx))
        .unwrap();
    let view = h.view.clone();
    let flies = |h: &Harness, cx: &mut TestAppContext, of: &[TabKey]| {
        h.frame(cx, |w, _| {
            of.iter().all(|tab| w.try_find(("card", *tab)).is_some())
        })
    };
    for frame in 0..3 {
        let (ends, strip) = h.frame(cx, |w, cx| {
            let rects = view.read(cx).stage_layout().rects.clone();
            let ends = rects
                .values()
                .map(|rect| rect.y + rect.h)
                .fold(0., f32::max);
            (ends, w.find("comparison").bounds().top())
        });
        assert!(px(ends) <= strip, "{frame}: {ends} {strip:?}");
    }
    turn(&h, cx, 100);
    let on = h.update(cx, |w, _| w.tabs().desks().on_screen());
    let gone: Vec<_> = [one, two]
        .into_iter()
        .filter(|tab| !on.contains(tab))
        .collect();
    assert!(!gone.is_empty() && flies(&h, cx, &gone));
    rest(&h, cx);
    let went = active(&h, cx);
    begin(&h, cx, StageMove::DockToBar(went));
    h.frame(cx, |w, _| assert!(w.try_find("comparison").is_none()));
    turn(&h, cx, 60);
    assert!(flies(&h, cx, &[went]));
    rest(&h, cx);
    // The room itself is another thing: with another one all are in their places at once.
    begin(&h, cx, StageMove::BringBack(went));
    assert!(is_moving(&h, cx));
    resize(&h, cx, 900., 600.);
    assert!(!is_moving(&h, cx));
}

/// Who opens the comparison with the keyboard from what lies over a web page goes on in it: the page does not
/// take the keys back. The button says that it is open.
#[gpui_kit::test]
async fn the_comparison_has_the_keyboard_that_a_web_page_had(cx: &mut TestAppContext) {
    use rweb_webview::scripted::Call;

    use super::commands::row_with_focus;
    use super::web_views::{generation, native};
    use ProviderId::{ChatGpt, Custom, Local};
    let (service, server) = (Service::start(), scripted::Server::default());
    let factory = ScriptedFactory::new();
    let (maker, registry) = (factory.clone(), service.registry());
    let with = move |w: BrowserWindow, embedder| {
        let mode = WebFallbackMode::UnrestrictedPublic;
        let profile = WebProfile::new::<&str>(mode, [], CookieJar::default()).unwrap();
        let web = WebSurfaces::new(Rc::new(profile), embedder).with_backend(maker);
        w.with_web(web).with_services(registry, Rc::new(Keys))
    };
    let pages = Rc::new(server.clone());
    let h = open_made(cx, pages, RuntimeLimits::DEFAULT, |rt| rt, with);
    resize(&h, cx, 1400., 900.);
    let results = scripted::Answer::full(200, "text/html", b"<p>the results</p>");
    server.answer_url(&format!("{}/find?q=tides", service.origin), results);
    launch(&h, cx, "tides", &[Custom]);
    h.until(cx, "the web view", |w, _| {
        matches!(w.active().slot(), Slot::Web(_))
    })
    .await;
    let surface = factory.last().unwrap();
    surface.run_pending();
    cx.run_until_parked();
    let web = active(&h, cx);
    let one = answers(&h, cx, &service, Local, TIDE, "It is at noon.").await;
    answers(&h, cx, &service, ChatGpt, TIDE, "Nobody knows.").await;
    let expanded = |h: &Harness, cx: &mut TestAppContext| {
        in_square(h, cx, one, |s, _| s.find("compare-open").expanded())
    };
    assert_eq!(expanded(&h, cx), Some(false));
    let native = native(&h, cx);
    stage(&h, cx, StageMove::Focus(web));
    native.generation.set(generation(&h, cx, web));
    h.press(cx, "secondary-?", 1);
    let is_there = |h: &Harness, cx: &mut TestAppContext| {
        let row = row_with_focus(h, cx);
        row.is_some_and(|row| row.starts_with("Compare the Answers"))
    };
    for _ in 0..60 {
        if !is_there(&h, cx) {
            h.press(cx, "down", 1);
        }
    }
    assert!(is_there(&h, cx));
    surface.take_calls();
    h.press(cx, "enter", 1);
    drawn(&h, cx);
    assert!(focused_below(&h, cx, "comparison-text"));
    assert!(!surface.take_calls().contains(&Call::Focus));
    assert_eq!(expanded(&h, cx), Some(true));
}

/// A press anywhere on a field has the caret in it, also beside its text: on one of the browser's, and on a
/// line of a page.
#[gpui_kit::test]
async fn a_field_has_the_keyboard_wherever_it_is_pressed(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    fixture::serve(&server, "/draft", "/draft", CapabilityMask::EMPTY);
    go(&h, cx, "/draft");
    h.ready(cx).await;
    let page = active(&h, cx);
    let tab = talk(&h, cx, ProviderId::Local);
    h.press(cx, "secondary-f", 1);
    for id in ["draft", "question", "find-field", "url-editing"] {
        let place = |h: &Harness, cx: &mut TestAppContext| {
            drawn(h, cx);
            h.frame(cx, |w, _| match id {
                "find-field" => w.find(id).bounds(),
                "draft" => w.within(("square", page)).within("page").find(id).bounds(),
                _ => w.within(("square", tab)).find(id).bounds(),
            })
        };
        if id == "url-editing" {
            h.press(cx, "secondary-l", 1);
        }
        let all = place(&h, cx);
        press_at(&h, cx, all.center());
        let text = |h: &Harness, cx: &mut TestAppContext| match id {
            "find-field" => {
                let field = h.update(cx, |w, _| w.find_field().clone());
                in_field(h, cx, &field).0
            }
            "question" => {
                let field = field_with_focus(h, cx);
                in_field(h, cx, &field).0
            }
            _ => {
                let field = super::field_with_focus(h, cx);
                in_field(h, cx, &field).0
            }
        };
        let was = text(&h, cx);
        let buttons = [MouseButton::Left, MouseButton::Middle, MouseButton::Right];
        for (x, y) in [(0., -1.), (0., 1.), (-1., 0.), (1., 0.)] {
            let rim = all.size / 2. - size(px(1.5), px(1.5));
            let at = all.center() + point(rim.width * x, rim.height * y);
            for button in buttons {
                if id == "draft" && button != MouseButton::Left {
                    // It has the page's menu there.
                    continue;
                }
                click_with(&h, cx, at, button, Modifiers::default());
                if h.frame(cx, |w, _| w.try_find("popup-menu").is_some()) {
                    h.press(cx, "escape", 1);
                }
                h.types(cx, "a");
                assert_eq!(
                    text(&h, cx).len(),
                    was.len() + 1,
                    "{id}: {x}, {y}, {button:?}"
                );
                h.press(cx, "backspace", 1);
            }
        }
        // The menu of the field is wherever its text can be, all the way up and down. The platform has one
        // of its own elsewhere. The field of a question has several lines, and a rim around them.
        #[cfg(target_os = "linux")]
        if matches!(id, "question" | "find-field") {
            let rim = px(if id == "question" { 6. } else { 3. });
            for y in [all.top() + rim, all.bottom() - rim] {
                let at = point(all.center().x, y);
                click_with(&h, cx, at, MouseButton::Right, Modifiers::default());
                assert!(
                    h.frame(cx, |w, _| w.try_find("popup-menu").is_some()),
                    "{id}: {y:?}"
                );
                h.press(cx, "escape", 1);
            }
        }
    }
}
