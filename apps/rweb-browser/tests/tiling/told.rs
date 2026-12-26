//! Every stop of Tab that is the browser's tells who cannot see it what it is.

use std::collections::{BTreeMap, BTreeSet};

use gpui_kit::test::TestQueryExt as _;
use rweb_browser::gpui::{CompareAnswers, ToggleMenu, ToggleShortcuts};
use rweb_browser::header::{HeaderPart, HeaderRoom};
use rweb_browser::providers::ProviderId;
use rweb_flow::selection::{DocPos, Granularity};

use crate::service::{CHAT_END, Keys, Service, chat};

use super::asking::{launch, shows, talk, window_with};
use super::bar::{resize, until_it_failed};
use super::commands::act;
use super::no_page::no_such_page;
use super::quitting::{asked, close};
use super::*;

/// The ids from the window's root to an element, as they are written.
type Path = Vec<String>;

fn path_of(element: &ElementSnapshot) -> Path {
    element.path().iter().map(ToString::to_string).collect()
}

/// How strong the line around each element is.
fn lines(w: &mut gpui_kit::Window) -> BTreeMap<Path, f32> {
    let all = w.elements();
    let line = |e: ElementSnapshot| {
        let boxes = boxes_at(w, e.bounds());
        let line = boxes.iter().map(|q| q.border_color.a).fold(0., f32::max);
        (path_of(&e), line)
    };
    all.into_iter().map(line).collect()
}

/// Goes round all stops of Tab, and says the ids of those of the browser's. Each has a role and a label.
#[track_caller]
fn stops(h: &Harness, cx: &mut TestAppContext, what: &str) -> BTreeSet<String> {
    let paths = paths_of_stops(h, cx, what).into_iter();
    paths.filter_map(|path| path.last().cloned()).collect()
}

/// The same with the ids of all that each is in.
#[track_caller]
fn paths_of_stops(h: &Harness, cx: &mut TestAppContext, what: &str) -> BTreeSet<Path> {
    let (mut came, mut last) = (BTreeSet::new(), Path::new());
    let mut told = BTreeSet::new();
    rest(h, cx);
    let mut before = h.frame(cx, |w, _| lines(w));
    for _ in 0..150 {
        h.press(cx, "tab", 1);
        rest(h, cx);
        let (now, found) = h.frame(cx, |w, _| {
            let (now, all) = (lines(w), w.elements());
            // A button of the browser's has a strong line now, faint where it leads nowhere. All others
            // say that they have the focus, as do those around them.
            let has_line = |e: &&ElementSnapshot| {
                let path = path_of(e);
                // That of a square says that it is the active one.
                let is_square = path.last().is_some_and(|id| id.starts_with("square-"));
                !is_square && now[&path] - before.get(&path).copied().unwrap_or_default() > 0.3
            };
            let has_focus = |e: &&ElementSnapshot| {
                let is_known = !format!("{e:?}").contains("binding missed");
                is_known && e.focused() == Some(true)
            };
            let inmost = |e: &&ElementSnapshot| e.path().len();
            let lined = all.iter().filter(has_line).max_by_key(inmost);
            let found = lined.or_else(|| all.iter().filter(has_focus).max_by_key(inmost));
            (now, found.cloned())
        });
        before = now;
        let found = found.unwrap_or_else(|| panic!("{what}: nothing has it after {last:?}"));
        last = path_of(&found);
        if !came.insert(last.clone()) {
            // Once round.
            return told;
        }
        // What a page draws is the page's to name.
        let mut within = last.iter().skip_while(|id| *id != "page");
        if within.any(|id| id == "root") {
            continue;
        }
        let label = found.label().unwrap_or_default();
        assert!(found.role().is_some(), "{what}: no role: {last:?}");
        assert!(!label.trim().is_empty(), "{what}: no label: {last:?}");
        told.insert(last.clone());
    }
    panic!("{what}: there is no end of them: {came:?}");
}

/// That these are among the stops `all`.
#[track_caller]
fn has(all: &BTreeSet<String>, ids: &[&str]) {
    for id in ids {
        assert!(all.contains(*id), "{id} is none of {all:?}");
    }
}

#[gpui_kit::test]
async fn every_stop_around_the_pages_is_told(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open_clocked(cx, Rc::new(server.clone()));
    // A page that asks for two things, one of which it gets, a document, and one that did not load.
    let asks = CapabilityMask::EMPTY;
    let asks = asks.with(Capability::ClipboardRead);
    let asks = asks.with(Capability::ClipboardWrite);
    fixture::serve(&server, "/draft", "/draft", asks);
    go(&h, cx, "/draft");
    h.ready(cx).await;
    let one = active(&h, cx);
    // With a page before it and one after it.
    let serve = |path| server.answer(path, scripted::Answer::frames(&long_document(path)));
    serve("/before");
    let two = beside(&h, cx, "/before").await;
    for path in ["/long", "/after"] {
        serve(path);
        go(&h, cx, path);
        h.ready(cx).await;
    }
    serve("/long");
    h.update(cx, |w, cx| w.back(cx));
    h.ready(cx).await;
    stage(&h, cx, StageMove::Open { beside: None });
    go(&h, cx, "/gone");
    h.until(cx, "the failure", |w, _| {
        matches!(w.active().load_state(), LoadState::Failed { .. })
    })
    .await;
    resize(&h, cx, 1600., 900.);
    // What a page asks for has just come, and no answer to it counts yet.
    let answers = ["prompt-deny", "prompt-allow-page", "prompt-allow-session"];
    has(&stops(&h, cx, "a page that asks"), &answers);
    let allows = |cx: &mut TestAppContext| {
        in_square(&h, cx, one, |s, cx| s.click("prompt-allow-page", cx));
        in_square(&h, cx, one, |s, _| s.try_find("pill-0").is_some())
    };
    assert!(!allows(cx));
    h.read_prompts(cx);
    assert!(allows(cx));
    let view = h.view.clone();
    h.frame(cx, |w, cx| {
        view.update(cx, |b, cx| {
            b.active_mut().set_notice("The site was updated.".into());
            b.toggle_devtools(w, cx);
            b.open_find(w, cx);
        })
    });
    h.types(cx, "number");
    let all = stops(&h, cx, "several squares");
    has(
        &all,
        &["desk-0", "pill-2", "new-tab", "spread", "menu-button"],
    );
    has(&all, &["back", "forward", "reload", "engine-badge", "url"]);
    has(&all, &["lock", "solo", "dock", "notice-dismiss", "pill-0"]);
    has(&all, &["prompt-deny", "prompt-allow-page", "document-flow"]);
    has(&all, &["find-previous", "find-next", "find-close"]);
    has(&all, &["page-retry", "page-details", "input-state"]);
    h.press(cx, "escape", 1);
    h.toggle_devtools(cx);

    // Over a selection.
    stage(&h, cx, StageMove::Focus(two));
    let document = h.update(cx, |w, _| w.document_of(two).cloned()).unwrap();
    document.update(cx, |d, cx| {
        let start = DocPos::new(3, 0);
        d.flow_mut().begin_selection(start, Granularity::Paragraph);
        cx.notify();
    });
    has(&stops(&h, cx, "a selection"), &["offer-search"]);

    // An empty tab, an address that is typed there, and a load that takes long.
    stage(&h, cx, StageMove::Open { beside: None });
    has(&stops(&h, cx, "an empty tab"), &["blank-compose"]);
    h.press(cx, "secondary-l", 1);
    h.types(cx, "http://example.com");
    h.press(cx, "enter", 1);
    has(&stops(&h, cx, "an address"), &["url-https", "input-state"]);
    h.press(cx, "escape", 1);
    let (answer, _body) = scripted::Answer::awaited();
    server.answer("/slow", answer);
    go(&h, cx, "/slow");
    cx.executor().advance_clock(Duration::from_secs(20));
    cx.run_until_parked();
    has(&stops(&h, cx, "a slow load"), &["stop", "page-stop"]);
    resize(&h, cx, 700., 900.);
    has(&stops(&h, cx, "a narrow window"), &["mobile-mode"]);
}

#[gpui_kit::test]
async fn every_stop_of_a_header_of_each_width_is_told(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open_clocked(cx, Rc::new(server.clone()));
    let serve = |path| server.answer(path, scripted::Answer::frames(&doc_bytes(path, path)));
    // Between two entries of its history, with another square beside it.
    for path in ["/a", "/b", "/c"] {
        serve(path);
        go(&h, cx, path);
        h.ready(cx).await;
    }
    serve("/b");
    h.update(cx, |w, cx| w.back(cx));
    h.ready(cx).await;
    let one = active(&h, cx);
    serve("/d");
    beside(&h, cx, "/d").await;
    stage(&h, cx, StageMove::Focus(one));
    let buttons = [
        (HeaderPart::Dock, "dock"),
        (HeaderPart::Solo, "solo"),
        (HeaderPart::Close, "close"),
        (HeaderPart::Forward, "forward"),
        (HeaderPart::History, "back"),
        (HeaderPart::History, "reload"),
    ];
    resize(&h, cx, 760., 700.);
    let mut seen = Vec::new();
    for of_a_hundred in 18..=70 {
        let ratio = of_a_hundred as f32 / 100.;
        let path = Vec::new();
        stage(&h, cx, StageMove::Resize { path, ratio });
        let header = in_square(&h, cx, one, |s, _| s.find("header").bounds());
        let room = HeaderRoom::of(header.size.width.into());
        if seen.contains(&room) {
            continue;
        }
        seen.push(room);
        let what = format!("a header {:?} wide", header.size.width);
        let mut all = paths_of_stops(&h, cx, &what);
        all.retain(|path| path.contains(&format!("square-{one}")));
        let all = all.into_iter().filter_map(|path| path.last().cloned());
        let all: BTreeSet<String> = all.collect();
        has(&all, &["engine-badge", "url", "lock", "document-flow"]);
        for (part, id) in buttons {
            assert_eq!(all.contains(id), room.has(part), "{id}, {what}");
        }
    }
    // From one with nothing but what is in each to one with everything.
    assert_eq!(seen.len(), HeaderPart::ALL.len() + 1);

    // The next page did not come, and the one before it shows still: wide and narrow.
    server.answer("/gone", no_such_page(503, "Later"));
    go(&h, cx, "/gone");
    until_it_failed(&h, cx).await;
    for ratio in [0.6, 0.18] {
        let path = Vec::new();
        stage(&h, cx, StageMove::Resize { path, ratio });
        has(&stops(&h, cx, "what went wrong"), &["strip-again", "lock"]);
    }
}

#[gpui_kit::test]
async fn a_document_is_called_by_its_title_if_that_says_anything(cx: &mut TestAppContext) {
    use rweb::data::PageData;
    use rweb::doc::{DocBlock, Document};
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    // As its tab is.
    let title = |cx: &mut TestAppContext| h.update(cx, |w, _| w.active().title());
    let called = |cx: &mut TestAppContext| {
        drawn(&h, cx);
        let document = h.frame(cx, |w, _| w.find("document-flow"));
        assert_eq!(document.label(), Some(&*title(cx)));
        document.label().unwrap().to_owned()
    };
    for (title, heading, says) in [
        ("A letter", "To Ada", "A letter"),
        ("A\nletter\u{202e}", "To Ada", "A letter"),
        (" ", "To Ada", "To Ada"),
        ("", "", "a · app.test"),
    ] {
        let text = DocBlock::text("What it says.");
        let document = Document::new().title(title);
        let document = document.block(DocBlock::heading(1, heading)).block(text);
        let page = PageData::Document(document);
        let page = scripted::Answer::frames(&scripted::data_page("/a", &page));
        server.answer("/a", page);
        go(&h, cx, "/a");
        h.ready(cx).await;
        assert_eq!(called(cx), says, "{title:?}");
    }
    // While another page is on its way the document is still that one, and its tab is called by the next.
    let (answer, _body) = scripted::Answer::fed();
    server.answer("/slow", answer);
    go(&h, cx, "/slow");
    cx.run_until_parked();
    drawn(&h, cx);
    assert_eq!(title(cx), "slow · app.test");
    let document = h.frame(cx, |w, _| w.find("document-flow"));
    assert_eq!(document.label(), Some("a · app.test"));
}

#[gpui_kit::test]
async fn every_stop_in_an_overlay_is_told(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/links", "/draft"]).await;
    h.update(cx, |w, cx| w.toggle_engine_info(cx));
    has(&stops(&h, cx, "the badge"), &["engine-info-close"]);
    act(&h, cx, Box::new(ToggleMenu));
    has(&stops(&h, cx, "the menu"), &["command-new-desk"]);
    act(&h, cx, Box::new(ToggleShortcuts));
    has(&stops(&h, cx, "the shortcuts"), &["command-new-desk"]);
    h.press(cx, "escape", 1);
    super::menus::on_pill(&h, cx, tabs[0]);
    has(&stops(&h, cx, "the menu of a tab"), &["about-close"]);
    h.press(cx, "escape", 1);
    super::menus::on_page(&h, cx, tabs[1]);
    has(&stops(&h, cx, "the menu of a page"), &["about-reload"]);
    h.press(cx, "escape", 1);
    h.update(cx, |w, cx| w.open_composer(cx));
    drawn(&h, cx);
    h.types(cx, "When?");
    let all = stops(&h, cx, "the composer");
    has(&all, &["composer-go", "composer-fresh-desk", "input-state"]);
    h.press(cx, "escape", 1);
    assert!(!close(&h, cx));
    assert!(asked(&h, cx).is_some());
    assert_eq!(stops(&h, cx, "before it quits").len(), 2);
}

#[gpui_kit::test]
async fn every_stop_of_a_conversation_is_told(cx: &mut TestAppContext) {
    use ProviderId::{ChatGpt, Local};
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 1600., 900.);
    server.answer("/long", scripted::Answer::frames(&long_document("/long")));
    go(&h, cx, "/long");
    h.ready(cx).await;
    // One in which nothing was asked, and one that is under way.
    talk(&h, cx, Local);
    has(&stops(&h, cx, "no question"), &["document-flow", "chip-1"]);
    let called = |cx: &mut TestAppContext| {
        let tab = active(&h, cx);
        in_square(&h, cx, tab, |s, _| s.find("document-flow"))
            .label()
            .map(str::to_owned)
    };
    assert_eq!(called(cx).as_deref(), Some("Local"));
    let part = service.answers(200);
    launch(&h, cx, "When?", &[Local]);
    let tab = active(&h, cx);
    part.send(&chat("At noon."));
    shows(&h, cx, tab, "At noon.").await;
    assert_eq!(called(cx).as_deref(), Some("When?"));
    let all = stops(&h, cx, "an answer that comes");
    has(&all, &["stop", "stop-answer", "chip-1", "input-state"]);
    in_square(&h, cx, tab, |s, cx| s.click("stop-answer", cx));
    has(
        &stops(&h, cx, "one that was stopped"),
        &["ask-again", "reload"],
    );
    // Two to the same question, in squares with room for all.
    resize(&h, cx, 2400., 900.);
    for id in [Local, ChatGpt] {
        service.says(200, &format!("{}{CHAT_END}", chat("At one.")));
        launch(&h, cx, "And then?", &[id]);
        let tab = active(&h, cx);
        h.until(cx, "the answer", |w, _| {
            !w.tabs().tab(tab).unwrap().answering()
        })
        .await;
    }
    has(&stops(&h, cx, "two answers"), &["compare", "compare-open"]);
    act(&h, cx, Box::new(CompareAnswers));
    let all = stops(&h, cx, "the comparison");
    has(&all, &["ask-to-compare", "comparison-close"]);
}
