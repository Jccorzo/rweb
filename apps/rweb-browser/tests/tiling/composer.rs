//! The composer: how it opens and closes, what it says of who gets what is typed in it, and that nothing
//! goes anywhere until the user has it.

use gpui_kit::test::TestQueryExt as _;
use gpui_kit::{Keystroke, point};
use rweb_browser::gpui::ToggleMenu;
use rweb_browser::providers::{ProviderId, ProviderRegistry, Secret, SecretLookup};
use rweb_browser::urlbar::UrlBar;

use crate::service::{KEY, Keys, NoKeys, Service, chat};

use super::asking::{conversation, said, shows, talk, window_with};
use super::gestures::{finds, in_overlay, press_at_once, typing};
use super::web_views::html_squares;
use super::*;

/// Whether the composer is open: then the last frame drew it, and it has the focus.
fn is_open(h: &Harness, cx: &mut TestAppContext) -> bool {
    drawn(h, cx);
    let open = h.update(cx, |w, _| w.composer_open());
    let shown = h.frame(cx, |w, _| w.try_find("composer").is_some());
    assert!(open == shown && (!open || in_overlay(h, cx)));
    open
}

/// Opens it with its key.
fn compose(h: &Harness, cx: &mut TestAppContext) {
    h.press(cx, "secondary-t", 1);
    assert!(is_open(h, cx));
}

/// What element `id` of it says, if it is drawn.
fn says(h: &Harness, cx: &mut TestAppContext, id: &'static str) -> Option<String> {
    drawn(h, cx);
    h.frame(cx, |w, _| {
        let found = w.within("composer").try_find(id)?;
        Some(found.label().unwrap_or_default().to_owned())
    })
}

/// What it says of each service that gets what is typed, in the order they are asked.
fn who(h: &Harness, cx: &mut TestAppContext) -> Vec<String> {
    drawn(h, cx);
    h.frame(cx, |w, _| {
        let elements = w.within("composer").elements().into_iter();
        let is_one = |id: &ElementId| id.to_string().starts_with("goes-");
        let ones = elements.filter(|e| e.path().last().is_some_and(is_one));
        ones.map(|e| e.label().unwrap_or_default().to_owned())
            .collect()
    })
}

/// Its buttons, each with whether it is on.
fn buttons(h: &Harness, cx: &mut TestAppContext) -> Vec<(String, bool)> {
    drawn(h, cx);
    h.frame(cx, |w, _| {
        let elements = w.within("composer").elements().into_iter();
        let buttons = elements.filter_map(|e| Some((e.label()?.to_owned(), e.selected()?)));
        buttons.collect()
    })
}

/// The services that show as chosen.
fn chosen(h: &Harness, cx: &mut TestAppContext) -> Vec<String> {
    let on = buttons(h, cx).into_iter().filter(|(_, on)| *on);
    on.map(|(name, _)| name).collect()
}

/// Clicks its buttons `ids`, one after the other.
fn choose(h: &Harness, cx: &mut TestAppContext, ids: &[&'static str]) {
    for id in ids {
        h.frame(cx, |w, cx| w.click(*id, cx));
        drawn(h, cx);
    }
}

/// What is typed in it.
fn typed(h: &Harness, cx: &mut TestAppContext) -> String {
    let field = field_with_focus(h, cx);
    in_field(h, cx, &field).0
}

/// Takes out what is typed in it, and types `text`.
fn type_anew(h: &Harness, cx: &mut TestAppContext, text: &str) {
    h.press(cx, "secondary-a", 1);
    h.press(cx, "backspace", 1);
    h.types(cx, text);
}

/// A key of one service alone, and which were looked up.
#[derive(Default)]
struct OneKey(RefCell<Vec<String>>);

impl SecretLookup for OneKey {
    fn secret(&self, name: &str) -> Option<Secret> {
        self.0.borrow_mut().push(name.to_owned());
        (name == "ANTHROPIC_API_KEY").then(|| Secret::new(KEY))
    }
}

const SENT: &str = "Only what you type is sent.";

#[gpui_kit::test]
async fn the_composer_says_who_gets_what(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let keys = Rc::new(OneKey::default());
    let h = window_with(cx, &server, ProviderRegistry::default(), keys.clone());
    compose(&h, cx);
    let offered: Vec<String> = buttons(&h, cx).into_iter().map(|(name, _)| name).collect();
    assert_eq!(
        offered,
        [
            "Kagi",
            "Google",
            "DuckDuckGo",
            "Claude",
            "Gemini",
            "ChatGPT",
            "Local",
            "On a fresh desk"
        ]
    );
    // The user's own search is chosen, and nothing else.
    assert_eq!(chosen(&h, cx), ["DuckDuckGo"]);
    let empty = "Type an address, or what to look for.";
    assert_eq!(says(&h, cx, "composer-says").as_deref(), Some(empty));

    // Each that gets it is named with where that goes, in the order they were chosen.
    choose(
        &h,
        cx,
        &["composer-local", "composer-chatgpt", "composer-claude"],
    );
    h.types(cx, "When?");
    let search = "DuckDuckGo, over the internet";
    let all = [
        search,
        "Local, on this machine",
        "ChatGPT, over the internet, needs a key: set OPENAI_API_KEY",
        "Claude, over the internet",
    ];
    assert_eq!(who(&h, cx), all);
    assert_eq!(says(&h, cx, "composer-says").as_deref(), Some(SENT));
    // A fifth is refused, until one goes. The focus stays in the field.
    choose(&h, cx, &["composer-gemini"]);
    let fifth = "a query goes to at most 4 services, not 5";
    assert_eq!(says(&h, cx, "composer-refused").as_deref(), Some(fifth));
    assert_eq!(who(&h, cx), all);
    choose(&h, cx, &["composer-chatgpt"]);
    assert_eq!(says(&h, cx, "composer-refused"), None);
    assert_eq!(who(&h, cx), [all[0], all[1], all[3]]);
    // Which keys are there was asked once, of those that were shown alone.
    let mut looked_up = keys.0.borrow().clone();
    looked_up.sort();
    assert_eq!(looked_up, ["ANTHROPIC_API_KEY", "OPENAI_API_KEY"]);

    // What is typed says who gets it: that goes before what was chosen, which is there again after.
    h.press(cx, "home", 1);
    h.types(cx, "@local ");
    assert_eq!(typed(&h, cx), "@local When?");
    assert_eq!(chosen(&h, cx), ["Local"]);
    assert_eq!(who(&h, cx), [all[1]]);
    choose(&h, cx, &["composer-claude"]);
    let named = "what it begins with says who gets it: take that out to choose here";
    assert_eq!(says(&h, cx, "composer-refused").as_deref(), Some(named));
    assert_eq!(who(&h, cx), [all[1]]);
    h.press(cx, "backspace", 7);
    assert_eq!(says(&h, cx, "composer-refused"), None);
    assert_eq!(who(&h, cx), [all[0], all[1], all[3]]);

    // An address goes to none of them.
    choose(&h, cx, &["composer-local", "composer-claude"]);
    type_anew(&h, cx, "shop.test/a?b=c");
    assert_eq!(chosen(&h, cx), [""; 0]);
    assert_eq!(who(&h, cx), [""; 0]);
    let opens = "Opens https://shop.test/a?b=c";
    assert_eq!(says(&h, cx, "composer-says").as_deref(), Some(opens));
    choose(&h, cx, &["composer-duckduckgo"]);
    let refused = says(&h, cx, "composer-refused").expect("it opens all the same");
    assert!(refused.contains("write !ddg before it"), "{refused}");
    // Of a long one the site is all there.
    let host = format!("shop.test.{}.elsewhere.test", "a".repeat(200));
    let field = field_with_focus(&h, cx);
    let long = format!("https://{host}/{}", "b".repeat(3000));
    h.frame(cx, |w, cx| {
        field.update(cx, |s, cx| s.set_value(long, w, cx));
    });
    let opens = says(&h, cx, "composer-says").expect("it opens");
    assert!(
        opens.starts_with(&format!("Opens https://{host}/bb")),
        "{opens}"
    );
    assert!(opens.ends_with("b…") && opens.len() < 600, "{opens}");

    // What cannot be done says why, before Enter and after it, and stays as it is.
    for (text, id, why) in [
        (
            "http://shop.test",
            "composer-says",
            "plain HTTP to another computer",
        ),
        (
            "!search tides",
            "composer-says",
            "there is no search of your own: set RWEB_SEARCH_URL",
        ),
        ("", "composer-says", empty),
    ] {
        type_anew(&h, cx, text);
        for _ in 0..2 {
            let line = says(&h, cx, id).expect(why);
            assert!(line.contains(why), "{line}");
            assert_eq!(who(&h, cx).len(), usize::from(text.is_empty()));
            h.press(cx, "enter", 1);
            assert!(is_open(&h, cx), "{text}");
            assert_eq!(typed(&h, cx), text);
            assert_eq!(says(&h, cx, "composer-refused"), None);
        }
    }
    choose(&h, cx, &["composer-duckduckgo"]);
    h.types(cx, "tides");
    let none = "choose a search or an AI service";
    assert_eq!(says(&h, cx, "composer-says").as_deref(), Some(none));
    h.press(cx, "enter", 1);
    assert!(is_open(&h, cx));
    assert_eq!(
        h.update(cx, |w, _| (w.tabs().len(), w.has_asked())),
        (1, false)
    );
    assert!(server.requests.borrow().is_empty());
}

#[gpui_kit::test]
async fn nothing_goes_to_a_service_until_the_user_asks(cx: &mut TestAppContext) {
    let service = Service::start();
    let net = Connects::default();
    let registry = service.registry();
    let with = move |w: BrowserWindow, _| w.with_services(registry, Rc::new(Keys));
    let pages = Rc::new(net.clone());
    let h = open_made(cx, pages, RuntimeLimits::DEFAULT, |rt| rt, with);
    // The user was at a page of where the search is, so the browser would connect to it ahead for an
    // address of it that is typed.
    let at = format!("{}/a", service.origin);
    let page = scripted::Answer::frames(&doc_bytes("/a", "A"));
    net.server.answer_url(&at, page);
    h.update(cx, |w, cx| w.submit(&at, cx));
    h.ready(cx).await;
    let page = active(&h, cx);
    let nothing = |h: &Harness, cx: &mut TestAppContext, what: &str| {
        cx.executor().advance_clock(Duration::from_secs(5));
        cx.run_until_parked();
        assert_eq!(service.asked().len(), 0, "{what}");
        assert_eq!(net.server.requests.borrow().len(), 1, "{what}");
        assert_eq!(net.ahead.take(), [""; 0], "{what}");
        assert!(!h.update(cx, |w, _| w.has_asked()), "{what}");
    };
    compose(&h, cx);
    nothing(&h, cx, "it is open");
    let all = ["composer-claude", "composer-gemini", "composer-local"];
    choose(&h, cx, &all);
    for text in ["tides", "@claude tides", "!search tides", &at] {
        type_anew(&h, cx, text);
        nothing(&h, cx, text);
    }
    // An address alone is no reason to connect either.
    choose(&h, cx, &all);
    assert!(says(&h, cx, "composer-says").is_some_and(|says| says.contains(&at)));
    nothing(&h, cx, "an address");
    h.press(cx, "escape", 1);
    nothing(&h, cx, "it was closed");
    h.press(cx, "secondary-l", 1);
    for text in ["tides", "@claude tides", "!search tides"] {
        type_anew(&h, cx, text);
        nothing(&h, cx, text);
    }
    h.press(cx, "escape", 1);
    let tab = talk(&h, cx, ProviderId::Claude);
    h.types(cx, "And");
    nothing(&h, cx, "an empty conversation");
    for tab in [page, tab] {
        stage(&h, cx, StageMove::ToggleLock(tab));
        nothing(&h, cx, "a lock");
    }
    // Then it does, and says nothing but what was typed.
    let part = service.answers(200);
    compose(&h, cx);
    choose(&h, cx, &["composer-search", "composer-local"]);
    h.types(cx, "When?");
    h.press(cx, "enter", 1);
    part.send(&chat("At noon."));
    let tab = active(&h, cx);
    shows(&h, cx, tab, "At noon.").await;
    let [asked] = &service.asked()[..] else {
        panic!("one request")
    };
    let messages = serde_json::json!([{ "role": "user", "content": "When?" }]);
    assert_eq!(asked.body["messages"], messages);
    assert_eq!(net.server.requests.borrow().len(), 1);
    assert!(h.update(cx, |w, _| w.has_asked()));
}

#[gpui_kit::test]
async fn a_question_goes_from_the_composer_to_three_squares(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    fixture::serve(&server, "/draft", "/draft", CapabilityMask::EMPTY);
    fixture::serve_page(&server, "/tall", "/tall", CapabilityMask::EMPTY);
    go(&h, cx, "/draft");
    h.ready(cx).await;
    let pages = [active(&h, cx), beside(&h, cx, "/tall").await];
    let on_screen =
        |h: &Harness, cx: &mut TestAppContext| h.update(cx, |w, _| w.tabs().desks().on_screen());

    // Each has a square of its own, and one that has no key says so there.
    compose(&h, cx);
    choose(
        &h,
        cx,
        &[
            "composer-search",
            "composer-claude",
            "composer-chatgpt",
            "composer-local",
        ],
    );
    h.types(cx, "When is high tide?");
    let part = service.answers(200);
    h.press(cx, "enter", 1);
    assert!(!is_open(&h, cx));
    let squares = on_screen(&h, cx);
    let asked = [ProviderId::Claude, ProviderId::ChatGpt, ProviderId::Local];
    let services = |h: &Harness, cx: &mut TestAppContext, squares: &[TabKey]| {
        h.update(cx, |w, _| {
            let service = |tab: &TabKey| conversation(w, *tab).provider();
            squares.iter().map(service).collect::<Vec<_>>()
        })
    };
    assert_eq!(services(&h, cx, &squares), asked);
    assert!(pages.iter().all(|page| !squares.contains(page)));
    part.send(&chat("At noon."));
    shows(&h, cx, squares[2], "At noon.").await;
    assert_eq!(
        said(&h, cx, squares[0]),
        "When is high tide?\nClaude needs a key: set ANTHROPIC_API_KEY."
    );
    assert_eq!(service.asked().len(), 1);
    // The focus is in the first of them, whose next question is typed right away.
    assert_eq!(active(&h, cx), squares[0]);
    h.types(cx, "And low tide?");
    assert_eq!(typed(&h, cx), "And low tide?");

    // On a desk that is empty the tabs of this one stay as they are.
    compose(&h, cx);
    assert_eq!(typed(&h, cx), "", "it is empty again");
    choose(
        &h,
        cx,
        &["composer-search", "composer-local", "composer-fresh-desk"],
    );
    h.types(cx, "Where?");
    let part = service.answers(200);
    h.press(cx, "enter", 1);
    assert!(!is_open(&h, cx), "though a desk was empty");
    let desk = h.update(cx, |w, _| w.tabs().desks().current_index());
    assert_eq!((desk, on_screen(&h, cx).len()), (1, 1));
    part.send(&chat("At the pier."));
    let tab = active(&h, cx);
    shows(&h, cx, tab, "At the pier.").await;
    stage(&h, cx, StageMove::SwitchDesk(0));
    assert_eq!(on_screen(&h, cx), squares);
    assert!(!is_open(&h, cx));

    // An address opens beside what is there.
    compose(&h, cx);
    server.answer_url(
        "http://localhost:4000/a",
        scripted::Answer::frames(&doc_bytes("/a", "A")),
    );
    h.types(cx, "localhost:4000/a");
    h.press(cx, "enter", 1);
    h.ready(cx).await;
    assert_eq!(h.document_title(cx), "A");
    let with_page = on_screen(&h, cx);
    assert_eq!(with_page.len(), 4);
    assert!(with_page.contains(&active(&h, cx)) && !squares.contains(&active(&h, cx)));
}

#[gpui_kit::test]
async fn secondary_k_is_the_page_s_when_the_page_bound_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/layers", "/keys"]).await;
    let [draft, layers, keys] = tabs[..] else {
        panic!()
    };
    let told = |w: &mut BrowserWindow| text_in(w, keys, "told");
    h.press(cx, "secondary-k", 1);
    assert!(!is_open(&h, cx));
    h.until(cx, "the page to hear of it", |w, _| told(w) == "look ")
        .await;
    // Its button cannot be used now. The key is the page's all the same.
    h.press(cx, "secondary-k", 1);
    assert!(!is_open(&h, cx));
    // Not while the user is in a field of the browser's: that keeps what is typed.
    h.press(cx, "secondary-l", 1);
    h.types(cx, "x");
    h.press(cx, "secondary-k", 1);
    assert!(is_open(&h, cx));
    h.press(cx, "escape", 1);
    assert!(!is_open(&h, cx) && typing(&h, cx, keys));
    h.press(cx, "escape", 1);
    assert_eq!(h.update(cx, |w, _| told(w)), "look ");

    // A page that did not bind it leaves it to the browser, also from a text field, and with find open.
    click(&h, cx, draft, "draft");
    h.press(cx, "secondary-f", 1);
    h.press(cx, "secondary-k", 1);
    assert!(is_open(&h, cx) && !finds(&h, cx));
    // It does nothing more while it is open, held down or pressed again.
    h.types(cx, "a");
    h.press(cx, "secondary-k", 2);
    assert_eq!((is_open(&h, cx), typed(&h, cx)), (true, "a".to_owned()));
    h.press(cx, "escape", 1);
    assert!(focused(&h, cx, draft, "draft"));

    // What is open over the page or in it keeps its keys.
    click(&h, cx, layers, "ask");
    assert!(draws(&h, cx, layers, "sheet"));
    h.press(cx, "secondary-k", 1);
    assert!(!is_open(&h, cx) && draws(&h, cx, layers, "sheet"));
    h.press(cx, "escape", 1);
    h.press(cx, "secondary-?", 1);
    h.press(cx, "secondary-k", 1);
    assert!(h.frame(cx, |w, _| w.try_find("shortcuts").is_some()));
    h.press(cx, "secondary-?", 1);
    h.press(cx, "secondary-k", 1);
    assert!(is_open(&h, cx));
}

#[gpui_kit::test]
async fn a_key_that_leads_to_another_page_is_over_there(cx: &mut TestAppContext) {
    use rweb_protocol::frame::StreamFlags;
    use rweb_runtime::ahead::{AheadEntry, AheadPhase};
    let server = scripted::Server::default();
    for path in ["/b", "/c"] {
        let ahead = data_stream(StreamFlags::FRAME_ONLY, path, path, None);
        server.answer(path, scripted::Answer::frames(&ahead));
    }
    let h = open_links(cx, &server).await;
    cx.executor().advance_clock(Duration::from_millis(500));
    h.until(cx, "both links to be held", |w, _| {
        let held = |e: &&AheadEntry| matches!(e.phase, AheadPhase::Held { .. });
        w.active().ahead().iter().filter(held).count() == 2
    })
    .await;
    // The page it leads to shows at once, and did not bind the key.
    let (load, _body) = scripted::Answer::fed();
    server.answer("/c", load);
    h.press(cx, "secondary-k", 1);
    assert_eq!(h.document_title(cx), "/c");
    assert!(!is_open(&h, cx));
    h.press(cx, "secondary-k", 1);
    assert!(is_open(&h, cx));
}

#[gpui_kit::test]
async fn an_html_page_with_the_keyboard_keeps_secondary_k(cx: &mut TestAppContext) {
    let (h, _views) = html_squares(cx).await;
    let native = Rc::new(FakeWebViews::default());
    let views: Rc<dyn NativeWebViews> = native.clone();
    let view = h.view.clone();
    h.frame(cx, |window, cx| {
        view.update(cx, |w, cx| w.set_native_web_views(views, window, cx))
    });
    // Whatever has what GPUI calls the focus: the platform hands on a key that the window leaves.
    for key in ["escape", "secondary-l"] {
        native.focused.set(false);
        h.press(cx, key, 1);
        native.focused.set(true);
        let left = h.frame(cx, |w, cx| {
            let key = Keystroke::parse_with_os("secondary-k", cx.platform_info().os);
            !w.dispatch_keystroke(key.expect("a key"), cx)
        });
        assert!(left, "{key}");
        assert!(!h.update(cx, |w, _| w.composer_open()), "{key}");
        assert!(native.focused.get(), "{key}");
    }
    // The composer's other key is the browser's own, and takes the keyboard from them.
    h.press(cx, "secondary-t", 1);
    assert!(is_open(&h, cx) && !native.focused.get());
}

#[gpui_kit::test]
async fn its_field_has_the_focus_whatever_the_frame_before_left_to_do(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    // The window looks after the focus once more when a frame was drawn with it in a page. That comes
    // when the composer is open and not drawn yet.
    click(&h, cx, tabs[0], "draft");
    let view = h.view.clone();
    let opened = cx.update_window(h.window, |_, w, cx| {
        view.update(cx, |b, cx| b.open_composer(cx));
        w.simulate_next_frame(cx);
    });
    opened.expect("the window is open");
    press_at_once(&h, cx, "a");
    assert_eq!(typed(&h, cx), "a");
}

/// Has the window begin with the composer, as one that was started without a URL.
fn started(cx: &mut TestAppContext, server: &scripted::Server) -> Harness {
    let pages = Rc::new(server.clone());
    let limits = RuntimeLimits::DEFAULT;
    let begins = |w: &mut BrowserWindow, window: &mut gpui_kit::Window, cx: &mut Context<_>| {
        w.start(window, cx)
    };
    open_begun(cx, pages, limits, |rt| rt, |w, _| w, begins)
}

#[gpui_kit::test]
async fn an_empty_desk_shows_the_composer_and_a_url_or_a_smoke_run_never_does(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let page = |path| scripted::Answer::frames(&doc_bytes(path, "A"));
    let h = started(cx, &server);
    // What is typed first is typed in it, and it opens in the tab that is there.
    assert!(h.update(cx, |w, _| w.composer_open()) && in_overlay(&h, cx));
    server.answer_url("http://localhost:4000/a", page("/a"));
    h.types(cx, "localhost:4000/a");
    press_at_once(&h, cx, "enter");
    h.ready(cx).await;
    assert!(!is_open(&h, cx));
    let desks = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, _| {
            (w.tabs().desks().current_index(), w.tabs().len())
        })
    };
    assert_eq!(desks(&h, cx), (0, 1));

    // The last tab was closed: there is an empty one, and the composer over it.
    h.press(cx, "secondary-w", 1);
    assert!(is_open(&h, cx));
    assert_eq!(desks(&h, cx), (0, 1));
    assert!(h.update(cx, |w, _| w.active().address().is_none()));
    // It is not in the way: once it is closed the tab is one like any other.
    h.press(cx, "escape", 1);
    assert!(!is_open(&h, cx));
    assert!(matches!(
        h.update(cx, |w, _| w.active().url_bar()),
        UrlBar::Idle
    ));
    h.press(cx, "secondary-l", 1);
    let empty = active(&h, cx);
    assert!(typing(&h, cx, empty));
    h.press(cx, "escape", 1);
    // A desk that has no tab yet, and a new one. Back on one that has an empty tab there is nothing.
    h.press(cx, "secondary-2", 1);
    assert_eq!((is_open(&h, cx), desks(&h, cx).0), (true, 1));
    h.press(cx, "secondary-1", 1);
    assert_eq!((is_open(&h, cx), desks(&h, cx).0), (false, 0));
    h.press(cx, "secondary-2", 1);
    assert_eq!((is_open(&h, cx), desks(&h, cx).0), (false, 1));
    h.update(cx, |w, cx| w.apply_stage(StageMove::AddDesk, cx))
        .expect("one more");
    assert_eq!((is_open(&h, cx), desks(&h, cx).0), (true, 3));
    h.press(cx, "escape", 1);
    // One tab of several leaves another, and an empty tab that was asked for is there without it: a new
    // one has its address field.
    h.new_tab(cx);
    let new = active(&h, cx);
    assert!(!is_open(&h, cx) && typing(&h, cx, new));
    h.press(cx, "secondary-w", 1);
    assert!(!is_open(&h, cx));
    h.update(cx, |w, cx| {
        let beside = StageMove::Open { beside: None };
        w.apply_stage(beside, cx).expect("there is room");
        assert!(!w.composer_open());
    });

    // A window by itself, one with a URL, and a smoke run whatever becomes of its tab.
    let h = open(cx, Rc::new(server.clone()));
    assert!(!is_open(&h, cx));
    server.answer_url("http://localhost:4000/b", page("/b"));
    h.update(cx, |w, cx| w.submit("localhost:4000/b", cx));
    h.ready(cx).await;
    assert!(!is_open(&h, cx));
    let h = open(cx, Rc::new(server.clone()));
    server.answer_url("http://localhost:4000/c", page("/c"));
    h.update(cx, |w, cx| {
        let urls = vec!["localhost:4000/c".to_owned()];
        let loads = rweb_browser::cli::SmokeLoads::Typed;
        let guard = Duration::from_secs(30);
        w.smoke(urls, loads, None, guard, Box::new(|_| ()), cx);
        assert!(!w.composer_open());
        let tab = w.tabs().desks().current().active().expect("a tab");
        w.apply_stage(StageMove::Close(tab), cx).expect("it closes");
        assert!(!w.composer_open());
    });
}

#[gpui_kit::test]
async fn escape_closes_the_composer_and_nothing_else(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/layers", "/draft"]).await;
    let [one, two] = tabs[..] else { panic!() };
    // A dialog of a page, and find, which closes as the composer opens.
    click(&h, cx, one, "ask");
    h.press(cx, "secondary-f", 1);
    assert!(finds(&h, cx));
    compose(&h, cx);
    assert!(!finds(&h, cx));
    h.types(cx, "tides");
    choose(&h, cx, &["composer-local", "composer-fresh-desk"]);
    let now = |h: &Harness, cx: &mut TestAppContext| (is_open(h, cx), draws(h, cx, one, "sheet"));
    assert_eq!(now(&h, cx), (true, true));
    h.press(cx, "escape", 1);
    assert_eq!(now(&h, cx), (false, true));
    assert!(focused(&h, cx, one, "name"), "the dialog has the keys");
    // What was typed and chosen went with it.
    compose(&h, cx);
    assert_eq!(typed(&h, cx), "");
    assert_eq!(chosen(&h, cx), ["DuckDuckGo"]);
    h.press(cx, "escape", 2);
    assert_eq!(now(&h, cx), (false, false));

    // An address that is being typed goes on, and so does the one in the page.
    stage(&h, cx, StageMove::Focus(two));
    h.press(cx, "secondary-l", 1);
    h.types(cx, "example");
    let address = field_with_focus(&h, cx);
    let half = in_field(&h, cx, &address).0;
    compose(&h, cx);
    h.types(cx, "tides");
    // A press on it, beside its field and its buttons, leaves it as it is, with the caret in the field.
    let words = h.frame(cx, |w, _| w.find("composer-says").bounds());
    press_at(&h, cx, words.center());
    assert!(is_open(&h, cx));
    assert_eq!(typed(&h, cx), "tides");
    // A click beside it closes it too, and does nothing else.
    press_at(&h, cx, point(px(20.), px(690.)));
    assert_eq!(now(&h, cx), (false, false));
    assert!(typing(&h, cx, two) && field_with_focus(&h, cx) == address);
    assert_eq!(in_field(&h, cx, &address).0, half);
}

#[gpui_kit::test]
async fn no_page_and_no_move_of_the_stage_reaches_the_composer(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/layers", "/draft", "/tall"]).await;
    let [one, two, three] = tabs[..] else {
        panic!()
    };
    stage(&h, cx, StageMove::Focus(one));
    compose(&h, cx);
    choose(&h, cx, &["composer-local"]);
    let mut text = String::new();
    let mut goes_on = |h: &Harness, cx: &mut TestAppContext, what: &str| {
        assert!(is_open(h, cx), "{what}");
        h.types(cx, "a");
        text.push('a');
        assert_eq!(typed(h, cx), text, "{what}");
        assert_eq!(chosen(h, cx), ["DuckDuckGo", "Local"], "{what}");
    };
    goes_on(&h, cx, "open");
    // A page opens a dialog, which has the focus once it can, and another page takes its place.
    h.update(cx, |w, cx| w.click_active_page("ask", cx));
    assert!(draws(&h, cx, one, "sheet"));
    goes_on(&h, cx, "a dialog");
    fixture::serve_page(&server, "/links", "/links", CapabilityMask::EMPTY);
    go(&h, cx, "/links");
    h.ready(cx).await;
    goes_on(&h, cx, "a load");
    for mv in [
        StageMove::Focus(two),
        StageMove::DockToBar(three),
        StageMove::Close(two),
        StageMove::Resized(500.),
    ] {
        let what = format!("{mv:?}");
        h.update(cx, |w, cx| w.apply_stage(mv, cx)).unwrap();
        goes_on(&h, cx, &what);
    }
    // Its command does nothing to one that is open.
    h.press(cx, "secondary-t", 1);
    goes_on(&h, cx, "its key again");
    assert!(!draws(&h, cx, one, "sheet"));
}

#[gpui_kit::test]
async fn what_has_no_place_to_open_stays_in_the_composer(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    // As many desks as there can be, and nothing but a blank tab on none of them.
    let desks = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, _| {
            let tabs = w.tabs().desks().all().iter().map(|desk| desk.len());
            tabs.collect::<Vec<_>>()
        })
    };
    for desk in 0..rweb_browser::desks::MAX_DESKS {
        let mv = match desk < desks(&h, cx).len() {
            true => StageMove::SwitchDesk(desk),
            false => StageMove::AddDesk,
        };
        stage(&h, cx, mv);
        stage(&h, cx, StageMove::Open { beside: None });
    }
    let before = desks(&h, cx);
    assert_eq!(before, [2; 9]);
    compose(&h, cx);
    h.types(cx, "@local When?");
    choose(&h, cx, &["composer-fresh-desk"]);
    h.press(cx, "enter", 1);
    assert!(is_open(&h, cx));
    let full = "there are 9 desks, the most there can be";
    assert_eq!(says(&h, cx, "composer-refused").as_deref(), Some(full));
    assert_eq!(typed(&h, cx), "@local When?");
    assert_eq!(chosen(&h, cx), ["Local", "On a fresh desk"]);
    assert_eq!((desks(&h, cx), service.asked().len()), (before, 0));
    // On this one there is.
    choose(&h, cx, &["composer-fresh-desk"]);
    assert_eq!(says(&h, cx, "composer-refused"), None);
    let part = service.answers(200);
    h.press(cx, "enter", 1);
    assert!(!is_open(&h, cx));
    part.send(&chat("At noon."));
    let tab = active(&h, cx);
    shows(&h, cx, tab, "At noon.").await;
}

#[gpui_kit::test]
async fn the_keys_go_through_the_composer(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    click(&h, cx, tabs[0], "draft");
    cx.write_to_clipboard(ClipboardItem::new_string("copied".into()));
    let at = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.frame(cx, |w, _| {
            let mut elements = w.within("composer").elements().into_iter();
            let focused = elements.find(|e| e.focused() == Some(true));
            let focused = focused.expect("something of it has the focus");
            focused.label().map(str::to_owned)
        })
    };
    let on = |name: &str| Some(name.to_owned());
    compose(&h, cx);
    h.types(cx, "ab");
    let field = field_with_focus(&h, cx);
    // In the field Left and Right are the caret's.
    h.press(cx, "left", 1);
    h.types(cx, "-");
    assert_eq!(in_field(&h, cx, &field).0, "a-b");
    for (key, to) in [
        ("tab", "Kagi"),
        ("right", "Google"),
        ("down", "DuckDuckGo"),
        ("right", "Claude"),
        ("left", "DuckDuckGo"),
        ("up", "Google"),
        ("shift-tab", "Kagi"),
    ] {
        h.press(cx, key, 1);
        assert_eq!(at(&h, cx), on(to), "{key}");
    }
    // Each is pressed as a button is. Nothing that is pressed there is for the page behind it.
    for key in ["space", "enter", "space"] {
        h.press(cx, key, 1);
    }
    assert_eq!(chosen(&h, cx), ["Kagi", "DuckDuckGo"]);
    for key in ["secondary-v", "secondary-a", "secondary-x", "x"] {
        h.press(cx, key, 1);
        assert_eq!(at(&h, cx), on("Kagi"), "{key}");
    }
    // Round, by the button of the desk and the field. A click goes to the field too.
    h.press(cx, "up", 1);
    assert_eq!(field_with_focus(&h, cx), field);
    h.press(cx, "down", 1);
    let line = h.frame(cx, |w, _| w.find("composer-field").bounds());
    press_at(&h, cx, line.center());
    assert_eq!(field_with_focus(&h, cx), field);
    h.press(cx, "up", 1);
    assert_eq!(at(&h, cx), on("On a fresh desk"));
    h.press(cx, "right", 1);
    assert_eq!(field_with_focus(&h, cx), field);
    // Its own edits stay in it: a copy of nothing is no copy of something in the page.
    h.press(cx, "end", 1);
    h.press(cx, "secondary-c", 1);
    assert!(is_open(&h, cx));
    h.press(cx, "secondary-v", 1);
    assert_eq!(in_field(&h, cx, &field).0, "a-bcopied");
    h.press(cx, "escape", 1);
    let field = field_with_focus(&h, cx);
    assert_eq!(in_field(&h, cx, &field).0, "first", "of the page");
}

#[gpui_kit::test]
async fn an_input_method_ends_what_it_composes_and_asks_nothing(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    compose(&h, cx);
    choose(&h, cx, &["composer-search", "composer-local"]);
    let field = field_with_focus(&h, cx);
    let composes = |h: &Harness, cx: &mut TestAppContext, text: &str| {
        h.frame(cx, |w, cx| {
            TestInput::new(handler(&field), w).compose_text(None, text, None, cx);
        });
    };
    composes(&h, cx, "high");
    assert_eq!(
        in_field(&h, cx, &field),
        ("high".to_owned(), Some(0..4), 4..4)
    );
    h.press(cx, "enter", 1);
    assert!(is_open(&h, cx));
    assert_eq!(in_field(&h, cx, &field), ("high".to_owned(), None, 4..4));
    assert!(!h.update(cx, |w, _| w.has_asked()));
    // It stays as it stands when the focus goes to a button and comes back.
    composes(&h, cx, " tide");
    h.press(cx, "tab", 1);
    h.press(cx, "shift-tab", 1);
    h.types(cx, "?");
    assert_eq!(
        in_field(&h, cx, &field),
        ("high tide?".to_owned(), None, 10..10)
    );
    let part = service.answers(200);
    h.press(cx, "enter", 1);
    part.send(&chat("At noon."));
    let tab = active(&h, cx);
    shows(&h, cx, tab, "At noon.").await;
    assert!(said(&h, cx, tab).starts_with("high tide?"));
}

#[gpui_kit::test]
async fn the_composer_keeps_its_field_however_small_the_window_is(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = window_with(cx, &server, ProviderRegistry::default(), Rc::new(NoKeys));
    compose(&h, cx);
    choose(
        &h,
        cx,
        &["composer-claude", "composer-chatgpt", "composer-gemini"],
    );
    h.types(cx, "When is high tide?");
    let in_window = |h: &Harness, cx: &mut TestAppContext, id: &'static str| {
        drawn(h, cx);
        h.frame(cx, |w, _| {
            let all = Bounds::new(Point::default(), w.bounds().size);
            let found = w.within("composer").find(id);
            found.visible() && found.bounds() == found.bounds().intersect(&all)
        })
    };
    let everything = [
        "composer-kagi",
        "composer-local",
        "goes-gemini",
        "composer-says",
        "composer-fresh-desk",
    ];
    for (width, height) in [(1000., 700.), (500., 400.), (260., 200.), (120., 90.)] {
        cx.simulate_window_resize(h.window, size(px(width), px(height)));
        cx.run_until_parked();
        assert!(is_open(&h, cx));
        let what = format!("{width} by {height}");
        assert!(in_window(&h, cx, "composer-field"), "{what}");
        if width >= 500. {
            for id in everything {
                assert!(in_window(&h, cx, id), "{id} at {what}");
            }
        }
        if height < 200. {
            continue;
        }
        // What the keyboard goes to comes into sight, there and back.
        for (key, id) in [("up", "composer-fresh-desk"), ("down", "composer-kagi")] {
            h.press(cx, key, 1);
            if key == "down" {
                h.press(cx, key, 1);
            }
            let seen = |w: &mut gpui_kit::Window| w.within("composer").find(id).visible();
            drawn(&h, cx);
            assert!(h.frame(cx, |w, _| seen(w)), "{id} at {what}");
        }
        h.press(cx, "up", 1);
        assert!(in_window(&h, cx, "composer-field"), "{what}");
        assert_eq!(typed(&h, cx), "When is high tide?");
    }
}

#[gpui_kit::test]
async fn every_way_to_the_composer_opens_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    h.frame(cx, |w, cx| w.click("new-tab", cx));
    assert!(is_open(&h, cx));
    assert_eq!(h.update(cx, |w, _| w.tabs().len()), 2, "and no tab");
    // The sheet has its row, with both keys. In the menu is what has no button: there a new tab is.
    h.press(cx, "secondary-?", 1);
    assert!(!is_open(&h, cx));
    let row = "command-search-or-ask";
    let says = h.frame(cx, |w, _| w.find(row).label().map(str::to_owned));
    let keys = match cfg!(target_os = "macos") {
        true => "⌘T or ⌘K",
        false => "Ctrl+T or Ctrl+K",
    };
    assert_eq!(says, Some(format!("Search or Ask ({keys})")));
    h.frame(cx, |w, cx| w.click(row, cx));
    leave_composer(&h, cx);
    let menu = Box::new(ToggleMenu);
    h.frame(cx, |w, cx| w.dispatch_action(menu, cx));
    drawn(&h, cx);
    let has = |id: &'static str| h.frame(cx, |w, _| w.try_find(id).is_some());
    assert_eq!(["command-new-tab", row].map(has), [true, false]);
    h.press(cx, "escape", 1);
    assert_eq!(active(&h, cx), tabs[1]);
}

#[gpui_kit::test]
async fn no_key_is_in_what_the_composer_holds(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = window_with(cx, &server, ProviderRegistry::default(), Rc::new(Keys));
    compose(&h, cx);
    choose(&h, cx, &["composer-claude", "composer-gemini"]);
    h.types(cx, "When?");
    assert_eq!(who(&h, cx).len(), 3, "their keys were looked up");
    let labels = h.frame(cx, |w, _| {
        let says = |e: ElementSnapshot| {
            let texts = [e.label(), e.value()].into_iter().flatten();
            texts.map(str::to_owned).collect::<Vec<_>>()
        };
        w.elements().into_iter().flat_map(says).collect::<Vec<_>>()
    });
    let models = h.update(cx, |w, _| format!("{:?} {:?}", w.tabs(), w.active()));
    assert!(labels.iter().any(|label| label == SENT));
    assert!(!labels.join("\n").contains(KEY) && !models.contains(KEY));
}
