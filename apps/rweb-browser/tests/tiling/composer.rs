//! Where the user searches and asks: the composer, how it opens and closes and what it says of who gets
//! what is typed in it; the address field, which does the same; and what of a square can go to another
//! service from its badge. Nothing goes anywhere until the user has it.

use gpui_kit::component::input::TextareaState;
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _};
use gpui_kit::{Keystroke, Modifiers, point};
use rweb_browser::gpui::{NewTab, ToggleEngineInfo, ToggleMenu, ToggleShortcuts};
use rweb_browser::providers::{ProviderId, ProviderRegistry, Secret, SecretLookup};
use rweb_browser::urlbar::Typing;
use rweb_webview::scripted::Call;

use crate::service::{CHAT_END, KEY, Keys, NoKeys, Service, chat};

use super::asking::{answered, conversation, question_with_focus, said, shows, talk, window_with};
use super::bar::{NOTHING, click_at, tab_to, untold};
use super::commands::act;
use super::find::query;
use super::gestures::{finds, in_overlay, press_at_once, typing};
use super::keyboard::ring;
use super::talk::{NoKey, Standing, stands};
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

/// What it says that Enter does.
fn does(h: &Harness, cx: &mut TestAppContext) -> String {
    says(h, cx, "composer-says").expect("a line")
}

/// What its button says that Enter does, in two words.
fn verb(h: &Harness, cx: &mut TestAppContext) -> String {
    says(h, cx, "composer-go").expect("a button")
}

/// Its buttons, each with whether it is on.
fn buttons(h: &Harness, cx: &mut TestAppContext) -> Vec<(String, bool)> {
    drawn(h, cx);
    h.frame(cx, |w, _| {
        let elements = w.within("composer").elements().into_iter();
        let buttons = elements.filter_map(|e| Some((e.label()?.to_owned(), e.checked()?)));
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

/// Its field, which has the focus.
fn its_field(h: &Harness, cx: &mut TestAppContext) -> Entity<TextareaState> {
    drawn(h, cx);
    let field = h.update(cx, |w, _| w.composer_field());
    let field = field.expect("it is open");
    let has_focus = h.frame(cx, |w, cx| {
        gpui_kit::Focusable::focus_handle(&field, cx).is_focused(w)
    });
    assert!(has_focus);
    field
}

/// The label of what of it has the focus.
fn at_stop(h: &Harness, cx: &mut TestAppContext) -> Option<String> {
    drawn(h, cx);
    h.frame(cx, |w, _| {
        let mut elements = w.within("composer").elements().into_iter();
        let focused = elements.find(|e| e.focused() == Some(true));
        let focused = focused.expect("something of it has the focus");
        focused.label().map(str::to_owned)
    })
}

/// What is typed in it.
pub(super) fn typed(h: &Harness, cx: &mut TestAppContext) -> String {
    let field = its_field(h, cx);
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
    // Which have no key is said before one is chosen.
    let offered: Vec<String> = buttons(&h, cx).into_iter().map(|(name, _)| name).collect();
    assert_eq!(
        offered,
        [
            "Kagi",
            "Google",
            "DuckDuckGo",
            "Claude",
            "Gemini, needs a key",
            "ChatGPT, needs a key",
            "Local",
            "On a fresh desk"
        ]
    );
    // The user's own search is chosen, and nothing else.
    assert_eq!(chosen(&h, cx), ["DuckDuckGo"]);
    let empty = "Type an address, or what to look for.";
    assert_eq!(
        (does(&h, cx).as_str(), verb(&h, cx).as_str()),
        (empty, "Search")
    );

    // A press chooses one alone, and it says who gets what is typed, where that goes and that nothing else
    // does.
    h.types(cx, "When?");
    assert_eq!(does(&h, cx), format!("Searches DuckDuckGo. {SENT}"));
    choose(&h, cx, &["composer-claude"]);
    assert_eq!(chosen(&h, cx), ["Claude"]);
    let claude = format!("Asks Claude, over the internet. {SENT}");
    assert_eq!((does(&h, cx), verb(&h, cx)), (claude, "Ask Claude".into()));
    // The other button of one adds it, and so does a press with the secondary key.
    choose(&h, cx, &["composer-add-local"]);
    let secondary = |id: &'static str, h: &Harness, cx: &mut TestAppContext| {
        h.frame(cx, |w, cx| {
            w.change_modifiers(Modifiers::secondary_key(cx), cx);
            w.click(id, cx);
            w.change_modifiers(Modifiers::none(), cx);
        });
        drawn(h, cx);
    };
    secondary("composer-chatgpt", &h, cx);
    assert_eq!(chosen(&h, cx), ["Claude", "ChatGPT, needs a key", "Local"]);
    let three = "Asks Claude and ChatGPT, over the internet, and Local, on this computer, each in a new square.";
    assert_eq!(
        (does(&h, cx), verb(&h, cx)),
        (format!("{three} {SENT}"), "Ask 3".into())
    );
    let lacks = "ChatGPT needs a key: set OPENAI_API_KEY. Nothing is sent to it until then.";
    assert_eq!(says(&h, cx, "lacks-chatgpt").as_deref(), Some(lacks));
    assert_eq!(says(&h, cx, "lacks-gemini"), None);
    // A fifth is refused, until one goes. The focus stays in the field.
    choose(&h, cx, &["composer-add-google"]);
    let four = does(&h, cx);
    assert!(
        four.starts_with("Searches Google and asks Claude and ChatGPT, over"),
        "{four}"
    );
    choose(&h, cx, &["composer-add-gemini"]);
    let fifth = "a query goes to at most 4 services, not 5";
    assert_eq!(says(&h, cx, "composer-refused").as_deref(), Some(fifth));
    assert_eq!(does(&h, cx), four);
    choose(&h, cx, &["composer-add-google"]);
    assert_eq!(says(&h, cx, "composer-refused"), None);
    assert_eq!(does(&h, cx), format!("{three} {SENT}"));
    // Which keys are there was asked once.
    let mut looked_up = keys.0.borrow().clone();
    looked_up.sort();
    assert_eq!(
        looked_up,
        ["ANTHROPIC_API_KEY", "GEMINI_API_KEY", "OPENAI_API_KEY"]
    );

    // What is typed says who gets it: that goes before what was chosen, which is there again after.
    h.press(cx, "home", 1);
    h.types(cx, "@local ");
    assert_eq!(typed(&h, cx), "@local When?");
    assert_eq!(chosen(&h, cx), ["Local"]);
    let local = format!("Asks Local, on this computer. {SENT}");
    assert_eq!(does(&h, cx), local);
    choose(&h, cx, &["composer-kagi"]);
    let named = "what it begins with says who gets it: take that out to choose here";
    assert_eq!(says(&h, cx, "composer-refused").as_deref(), Some(named));
    assert_eq!(does(&h, cx), local);
    h.press(cx, "backspace", 7);
    assert_eq!(says(&h, cx, "composer-refused"), None);
    assert_eq!(does(&h, cx), format!("{three} {SENT}"));

    // The next one opened looks again, for the user may have set a key.
    h.press(cx, "escape", 1);
    compose(&h, cx);
    assert_eq!(keys.0.borrow().len(), 6);
    // What cannot be done says why, before Enter and after it, and stays as it is.
    for (text, why) in [
        (
            "http://shop.test",
            "rweb opens http only from this computer. Try https://shop.test/ instead.",
        ),
        (
            "!search tides",
            "there is no search of your own: set RWEB_SEARCH_URL",
        ),
        ("", empty),
    ] {
        type_anew(&h, cx, text);
        for _ in 0..2 {
            assert_eq!(does(&h, cx), why);
            h.press(cx, "enter", 1);
            choose(&h, cx, &["composer-go"]);
            assert!(is_open(&h, cx), "{text}");
            assert_eq!(typed(&h, cx), text);
            assert_eq!(says(&h, cx, "composer-refused"), None);
        }
    }
    assert_eq!(
        h.update(cx, |w, _| (w.tabs().len(), w.has_asked())),
        (1, false)
    );
    assert!(server.requests.borrow().is_empty());
}

#[gpui_kit::test]
async fn an_address_opens_from_the_composer_and_can_be_asked_instead(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let instead = |h: &Harness, cx: &mut TestAppContext| says(h, cx, "composer-instead");
    compose(&h, cx);
    h.types(cx, "shop.test/a?b=c");
    // Whichever one is chosen, and it says where: this tab is empty.
    let opens = "Opens https://shop.test/a?b=c, in the empty tab.";
    let search = "Search with your own search for “shop.test/a?b=c” instead";
    for (id, says) in [
        ("composer-search", search),
        ("composer-kagi", "Search Kagi for “shop.test/a?b=c” instead"),
        ("composer-local", "Ask Local “shop.test/a?b=c” instead"),
    ] {
        choose(&h, cx, &[id]);
        assert_eq!(
            (does(&h, cx).as_str(), verb(&h, cx).as_str()),
            (opens, "Open")
        );
        assert_eq!(chosen(&h, cx).len(), 1);
        assert_eq!(instead(&h, cx).as_deref(), Some(says));
    }
    choose(&h, cx, &["composer-fresh-desk"]);
    let fresh = "Opens https://shop.test/a?b=c, on a fresh desk.";
    assert_eq!(does(&h, cx), fresh);
    choose(&h, cx, &["composer-fresh-desk"]);
    // With more words after it, it is a question; and for several services.
    h.types(cx, " is what?");
    let asks = format!("Asks Local, on this computer. {SENT}");
    assert_eq!((does(&h, cx), instead(&h, cx)), (asks, None));
    type_anew(&h, cx, "shop.test");
    choose(&h, cx, &["composer-add-kagi"]);
    assert_eq!((verb(&h, cx), instead(&h, cx)), ("Ask 2".into(), None));
    choose(&h, cx, &["composer-search"]);
    // Of a long one the site is all there.
    let host = format!("shop.test.{0}.{0}.{0}.elsewhere.test", "a".repeat(60));
    let long = format!("https://{host}/{}", "b".repeat(3000));
    let field = its_field(&h, cx);
    h.frame(cx, |w, cx| {
        field.update(cx, |s, cx| s.set_value(long, w, cx));
    });
    let opens = does(&h, cx);
    let site = format!("Opens https://{host}/bb");
    assert!(opens.starts_with(&site), "{opens}");
    assert!(
        opens.ends_with("b…, in the empty tab.") && opens.len() < 600,
        "{opens}"
    );
    assert_eq!(instead(&h, cx), None, "it is longer than a search takes");
    choose(&h, cx, &["composer-local"]);
    assert!(instead(&h, cx).is_some_and(|says| says.len() < 600));
    choose(&h, cx, &["composer-search"]);

    // Down goes to the row, and Up back. It is taken by a press and by Enter there.
    type_anew(&h, cx, "main.rs");
    let row = "Search with your own search for “main.rs” instead";
    let on_row = |h: &Harness, cx: &mut TestAppContext| at_stop(h, cx).as_deref() == Some(row);
    h.press(cx, "down", 1);
    assert!(on_row(&h, cx));
    h.press(cx, "up", 1);
    assert_eq!(typed(&h, cx), "main.rs");
    h.press(cx, "down", 1);
    let results = format!("{}/find?q=main.rs", service.origin);
    let page = scripted::Answer::frames(&doc_bytes("/find", "Found"));
    server.answer_url(&results, page);
    h.press(cx, "enter", 1);
    assert!(!is_open(&h, cx));
    h.ready(cx).await;
    assert_eq!(h.document_title(cx), "Found");
    // Beside a page, and to the AI service that is chosen.
    compose(&h, cx);
    h.types(cx, "main.rs");
    let beside = "Opens https://main.rs/, beside the active square.";
    assert_eq!(does(&h, cx), beside);
    let part = service.answers(200);
    choose(&h, cx, &["composer-local", "composer-instead"]);
    assert!(!is_open(&h, cx));
    part.send(&chat("A file."));
    let tab = active(&h, cx);
    shows(&h, cx, tab, "A file.").await;
    assert!(said(&h, cx, tab).starts_with("main.rs"));
    let of_pages = server.requests.borrow().len();
    assert_eq!((of_pages, service.asked().len()), (1, 1));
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
    let all = [
        "composer-claude",
        "composer-add-gemini",
        "composer-add-local",
    ];
    choose(&h, cx, &all);
    for text in ["tides", "@claude tides", "!search tides", &at] {
        type_anew(&h, cx, text);
        nothing(&h, cx, text);
    }
    // An address alone is no reason to connect either.
    choose(&h, cx, &["composer-search"]);
    assert!(does(&h, cx).contains(&at));
    nothing(&h, cx, "an address");
    h.press(cx, "escape", 1);
    nothing(&h, cx, "it was closed");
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
    choose(&h, cx, &["composer-local"]);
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
            "composer-claude",
            "composer-add-chatgpt",
            "composer-add-local",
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
    let missing = Standing::NoKey(NoKey::NotSet("ANTHROPIC_API_KEY"));
    stands(&h, cx, squares[0], missing).await;
    assert_eq!(said(&h, cx, squares[0]), "When is high tide?\nClaude");
    assert_eq!(service.asked().len(), 1);
    // The focus is in the first of them, whose next question is typed right away.
    assert_eq!(active(&h, cx), squares[0]);
    h.types(cx, "And low tide?");
    let question = question_with_focus(&h, cx).expect("the field of a question");
    assert_eq!(in_field(&h, cx, &question).0, "And low tide?");

    // On a desk that is empty the tabs of this one stay as they are.
    compose(&h, cx);
    assert_eq!(typed(&h, cx), "", "it is empty again");
    choose(&h, cx, &["composer-local", "composer-fresh-desk"]);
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
    assert!(is_open(&h, cx) && finds(&h, cx));
    // It does nothing more while it is open, held down or pressed again.
    h.types(cx, "a");
    h.press(cx, "secondary-k", 2);
    assert_eq!((is_open(&h, cx), typed(&h, cx)), (true, "a".to_owned()));
    h.press(cx, "escape", 1);
    assert!(!is_open(&h, cx) && finds(&h, cx), "find is as it was");
    h.press(cx, "escape", 1);
    assert!(!finds(&h, cx) && focused(&h, cx, draft, "draft"));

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
    // It is not in the way: once it is closed the tab is one like any other, which asks for an address.
    let empty = active(&h, cx);
    assert!(!typing(&h, cx, empty), "not behind it");
    h.press(cx, "escape", 1);
    assert!(!is_open(&h, cx) && typing(&h, cx, empty));
    server.answer_url("http://localhost:4000/a", page("/a"));
    h.types(cx, "localhost:4000/a");
    h.press(cx, "enter", 1);
    h.ready(cx).await;
    // A desk that has no tab yet, a new one, and one the user comes back to that has an empty tab alone.
    let to = |h: &Harness, cx: &mut TestAppContext, key: &str| {
        h.press(cx, key, 1);
        (is_open(h, cx), desks(h, cx).0)
    };
    assert_eq!(to(&h, cx, "secondary-2"), (true, 1));
    assert_eq!(to(&h, cx, "secondary-1"), (false, 0));
    assert_eq!(to(&h, cx, "secondary-2"), (true, 1));
    // There it is no news: a move on the desk itself opens nothing.
    h.press(cx, "escape", 1);
    let here = active(&h, cx);
    stage(&h, cx, StageMove::Focus(here));
    assert!(!is_open(&h, cx));
    h.update(cx, |w, cx| w.apply_stage(StageMove::AddDesk, cx))
        .expect("one more");
    assert_eq!((is_open(&h, cx), desks(&h, cx).0), (true, 3));
    // One that has an empty tab beside another is left as it was.
    h.press(cx, "escape", 1);
    h.new_tab(cx);
    assert_eq!(to(&h, cx, "secondary-1"), (false, 0));
    assert_eq!(to(&h, cx, "secondary-4"), (false, 3));
    h.press(cx, "secondary-w", 1);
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
    // A dialog of a page, and find, which stays as it is below the composer.
    click(&h, cx, one, "ask");
    h.press(cx, "secondary-f", 1);
    assert!(finds(&h, cx));
    compose(&h, cx);
    assert!(finds(&h, cx));
    h.types(cx, "tides");
    choose(&h, cx, &["composer-add-local", "composer-fresh-desk"]);
    let now = |h: &Harness, cx: &mut TestAppContext| (is_open(h, cx), draws(h, cx, one, "sheet"));
    assert_eq!(now(&h, cx), (true, true));
    h.press(cx, "escape", 1);
    assert_eq!(now(&h, cx), (false, true));
    h.types(cx, "x");
    assert_eq!(
        query(&h, cx).as_deref(),
        Some("x"),
        "find has the keys again"
    );
    // What was typed and chosen went with it.
    compose(&h, cx);
    assert_eq!(typed(&h, cx), "");
    assert_eq!(chosen(&h, cx), ["DuckDuckGo"]);
    h.press(cx, "escape", 1);
    assert_eq!((now(&h, cx), finds(&h, cx)), ((false, true), true));
    h.press(cx, "escape", 1);
    assert_eq!((now(&h, cx), finds(&h, cx)), ((false, true), false));
    assert!(focused(&h, cx, one, "name"), "the dialog has the keys");
    h.press(cx, "escape", 1);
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
    choose(&h, cx, &["composer-local"]);
    press_at(&h, cx, point(px(20.), px(690.)));
    assert_eq!(now(&h, cx), (false, false));
    assert!(typing(&h, cx, two) && field_with_focus(&h, cx) == address);
    assert_eq!(in_field(&h, cx, &address).0, half);
    // The user only left it: what they typed and chose is there, to go on with or to type over.
    compose(&h, cx);
    let field = its_field(&h, cx);
    assert_eq!(in_field(&h, cx, &field), ("tides".to_owned(), None, 0..5));
    assert_eq!(chosen(&h, cx), ["Local"]);
    h.types(cx, "b");
    assert_eq!(typed(&h, cx), "b");
    // With another overlay in its place too. Nothing typed is nothing to keep.
    h.press(cx, "secondary-?", 2);
    compose(&h, cx);
    assert_eq!(typed(&h, cx), "b");
    h.press(cx, "backspace", 1);
    press_at(&h, cx, point(px(20.), px(690.)));
    compose(&h, cx);
    assert_eq!(chosen(&h, cx), ["DuckDuckGo"]);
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
    choose(&h, cx, &["composer-add-local"]);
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
    let on = |name: &str| Some(name.to_owned());
    compose(&h, cx);
    h.types(cx, "ab");
    let field = its_field(&h, cx);
    // In the field Left and Right are the caret's.
    h.press(cx, "left", 1);
    h.types(cx, "-");
    assert_eq!(in_field(&h, cx, &field).0, "a-b");
    for (key, to) in [
        ("tab", "Search"),
        ("tab", "Kagi"),
        ("right", "Add Kagi"),
        ("right", "Google"),
        ("down", "Add Google"),
        // The one that is chosen alone can be neither added nor taken out.
        ("right", "DuckDuckGo"),
        ("right", "Claude, needs a key"),
        ("left", "DuckDuckGo"),
        ("up", "Add Google"),
        ("shift-tab", "Google"),
        ("left", "Add Kagi"),
    ] {
        h.press(cx, key, 1);
        assert_eq!(at_stop(&h, cx), on(to), "{key}");
    }
    // Each is pressed as a button is. Nothing that is pressed there is for the page behind it.
    for (key, both) in [("space", true), ("enter", false), ("space", true)] {
        h.press(cx, key, 1);
        assert_eq!(chosen(&h, cx).len(), 1 + usize::from(both), "{key}");
        assert_eq!(
            at_stop(&h, cx),
            on(["Add Kagi", "Take Kagi out"][usize::from(both)])
        );
    }
    for key in ["secondary-v", "secondary-a", "secondary-x", "x"] {
        h.press(cx, key, 1);
        assert_eq!(at_stop(&h, cx), on("Take Kagi out"), "{key}");
    }
    h.press(cx, "left", 1);
    h.press(cx, "enter", 1);
    assert_eq!(chosen(&h, cx), ["Kagi"]);
    // Round, by the button beside the field. A click goes to the field too.
    h.press(cx, "up", 2);
    assert_eq!(its_field(&h, cx), field);
    h.press(cx, "down", 1);
    let line = h.frame(cx, |w, _| w.find("composer-field").bounds());
    press_at(&h, cx, line.center());
    assert_eq!(its_field(&h, cx), field);
    h.press(cx, "up", 1);
    assert_eq!(at_stop(&h, cx), on("On a fresh desk"));
    h.press(cx, "right", 1);
    assert_eq!(its_field(&h, cx), field);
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
async fn a_question_can_have_several_lines(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    compose(&h, cx);
    choose(&h, cx, &["composer-local"]);
    let field = its_field(&h, cx);
    let high = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.frame(cx, |w, _| w.find("composer-field").bounds().size.height)
    };
    assert_eq!(high(&h, cx), px(40.));
    h.types(cx, "one");
    h.press(cx, "shift-enter", 1);
    assert!(is_open(&h, cx) && !h.update(cx, |w, _| w.has_asked()));
    // What is pasted keeps its lines too.
    cx.write_to_clipboard(ClipboardItem::new_string("two\nthree".into()));
    h.press(cx, "secondary-v", 1);
    assert_eq!(typed(&h, cx), "one\ntwo\nthree");
    assert_eq!(high(&h, cx), px(40. + 2. * 18.));
    // Up and Down are the caret's, as long as there is a line for it.
    let caret = |h: &Harness, cx: &mut TestAppContext| in_field(h, cx, &field).2.start;
    let mut at = vec![caret(&h, cx)];
    for key in ["up", "up", "down", "down"] {
        h.press(cx, key, 1);
        at.push(caret(&h, cx));
        assert_eq!(its_field(&h, cx), field, "{key}");
    }
    assert_eq!((at[0], at[2], at[4]), (13, 3, 13), "{at:?}");
    h.press(cx, "down", 1);
    assert_eq!(at_stop(&h, cx).as_deref(), Some("Ask Local"));
    h.press(cx, "up", 1);
    assert_eq!(its_field(&h, cx), field);
    let part = service.answers(200);
    h.press(cx, "enter", 1);
    assert!(!is_open(&h, cx));
    part.send(&chat("At noon."));
    let tab = active(&h, cx);
    shows(&h, cx, tab, "At noon.").await;
    assert_eq!(
        service.asked()[0].body["messages"][0]["content"],
        "one\ntwo\nthree"
    );
}

#[gpui_kit::test]
async fn an_input_method_ends_what_it_composes_and_asks_nothing(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    compose(&h, cx);
    choose(&h, cx, &["composer-local"]);
    let field = its_field(&h, cx);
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
        &[
            "composer-add-claude",
            "composer-add-chatgpt",
            "composer-add-gemini",
        ],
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
        "composer-add-local",
        "composer-says",
        "composer-fresh-desk",
    ];
    for (width, height) in [(1000., 700.), (500., 400.), (260., 200.), (120., 90.)] {
        cx.simulate_window_resize(h.window, size(px(width), px(height)));
        cx.run_until_parked();
        assert!(is_open(&h, cx));
        let what = format!("{width} by {height}");
        assert!(in_window(&h, cx, "composer-field"), "{what}");
        // The button that does what Enter does is there while the field has room beside it.
        let go = says(&h, cx, "composer-go").is_some();
        assert_eq!(
            go && in_window(&h, cx, "composer-go"),
            width > 200.,
            "{what}"
        );
        let field = h.frame(cx, |w, _| w.find("composer-field").bounds());
        assert!(field.size.width > px(70.), "{what}");
        if width >= 500. {
            for id in everything {
                assert!(in_window(&h, cx, id), "{id} at {what}");
            }
            // What a service lacks is below that, and there without scrolling where the window is higher.
            assert!(height < 700. || in_window(&h, cx, "lacks-gemini"), "{what}");
        }
        if height < 200. {
            continue;
        }
        // What the keyboard goes to comes into sight, there and back.
        for (key, times, id) in [
            ("shift-tab", 1, "composer-fresh-desk"),
            ("down", 3, "composer-kagi"),
        ] {
            h.press(cx, key, times);
            let seen = |w: &mut gpui_kit::Window| w.within("composer").find(id).visible();
            drawn(&h, cx);
            assert!(h.frame(cx, |w, _| seen(w)), "{id} at {what}");
        }
        h.press(cx, "up", 2);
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
    // The sheet has its row, with both keys. The menu has none: there is a button for it beside it.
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
    assert_eq!(["command-new-desk", row].map(has), [true, false]);
    h.press(cx, "escape", 1);
    assert_eq!(active(&h, cx), tabs[1]);
    // An empty tab has a button for it in the place of a page, which says its key too.
    h.new_tab(cx);
    let says = h.frame(cx, |w, _| w.find("blank-compose").bounds().size.height);
    assert_eq!(says, px(36.));
    h.frame(cx, |w, cx| w.click("blank-compose", cx));
    assert!(is_open(&h, cx));
}

#[gpui_kit::test]
async fn it_opens_by_itself_on_a_desk_that_a_tab_left_and_over_nothing_that_is_open(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let go_to = |h: &Harness, cx: &mut TestAppContext, mv: StageMove| {
        begin(h, cx, mv);
        rest(h, cx);
        is_open(h, cx)
    };
    // The only tab goes to another desk, and nothing is left on this one.
    let away = StageMove::MoveToDesk {
        tab: tabs[0],
        desk: 1,
    };
    assert!(go_to(&h, cx, away));
    h.press(cx, "escape", 1);
    assert!(!go_to(&h, cx, StageMove::SwitchDesk(1)));
    assert!(go_to(&h, cx, StageMove::SwitchDesk(0)));
    h.press(cx, "escape", 1);
    assert!(!go_to(&h, cx, StageMove::SwitchDesk(1)));
    // Who looks for something through the desks goes on with that.
    h.press(cx, "secondary-f", 1);
    h.types(cx, "x");
    assert!(!go_to(&h, cx, StageMove::SwitchDesk(0)));
    assert_eq!(query(&h, cx).as_deref(), Some("x"));
    h.press(cx, "secondary-t", 1);
    assert!(is_open(&h, cx), "but where they ask for it");
    assert_eq!(query(&h, cx).as_deref(), Some("x"));
    h.press(cx, "escape", 1);
    assert_eq!(query(&h, cx).as_deref(), Some("x"));
    h.press(cx, "escape", 1);
    assert_eq!(query(&h, cx), None);
    // Nor does it take the place of another overlay.
    assert!(!go_to(&h, cx, StageMove::SwitchDesk(1)));
    act(&h, cx, Box::new(ToggleMenu));
    assert!(!go_to(&h, cx, StageMove::SwitchDesk(0)));
    assert!(in_overlay(&h, cx));
}

#[gpui_kit::test]
async fn all_of_it_is_told_to_who_cannot_see_it(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    fixture::serve(&server, "/draft", "/draft", CapabilityMask::EMPTY);
    go(&h, cx, "/draft");
    h.ready(cx).await;
    let page = active(&h, cx);
    compose(&h, cx);
    assert_eq!(untold(&h, cx), NOTHING);
    choose(&h, cx, &["composer-claude", "composer-add-gemini"]);
    h.types(cx, "When?");
    assert_eq!(untold(&h, cx), NOTHING);
    h.press(cx, "escape", 1);
    // The conversations with their chips, the comparison, and what is offered elsewhere.
    let (first, _part) = answered(&h, cx, &service, "When?", "At noon. Bring a hat.").await;
    assert_eq!(untold(&h, cx), NOTHING);
    stage(&h, cx, StageMove::ToggleLock(page));
    assert_eq!(untold(&h, cx), NOTHING);
    let view = h.update(cx, |w, _| w.document_of(first).cloned()).unwrap();
    view.update(cx, |d, cx| d.select_all(cx));
    assert_eq!(untold(&h, cx), NOTHING);
    talk(&h, cx, ProviderId::Claude);
    h.types(cx, "When?");
    h.press(cx, "enter", 1);
    assert_eq!(untold(&h, cx), NOTHING);
    // What the browser lists.
    let lists: [Box<dyn gpui_kit::Action>; 2] = [Box::new(ToggleMenu), Box::new(ToggleShortcuts)];
    for list in lists {
        act(&h, cx, list);
        assert!(in_overlay(&h, cx));
        assert_eq!(untold(&h, cx), NOTHING);
        h.press(cx, "escape", 1);
    }
}

#[gpui_kit::test]
async fn no_key_is_in_what_the_composer_holds(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = window_with(cx, &server, ProviderRegistry::default(), Rc::new(Keys));
    compose(&h, cx);
    choose(&h, cx, &["composer-claude", "composer-add-gemini"]);
    h.types(cx, "When?");
    let labels = h.frame(cx, |w, _| {
        let says = |e: ElementSnapshot| {
            let texts = [e.label(), e.value()].into_iter().flatten();
            texts.map(str::to_owned).collect::<Vec<_>>()
        };
        w.elements().into_iter().flat_map(says).collect::<Vec<_>>()
    });
    let models = h.update(cx, |w, _| format!("{:?} {:?}", w.tabs(), w.active()));
    assert!(labels.iter().any(|label| label.ends_with(SENT)));
    assert!(!labels.join("\n").contains(KEY) && !models.contains(KEY));
}

/// What the line below the header of `tab` says that Enter does, if there is one.
fn line(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Option<String> {
    in_square(h, cx, tab, |s, _| {
        let found = s.try_find("url-says")?;
        Some(found.label().unwrap_or_default().to_owned())
    })
}

/// Clicks element `id` of the browser's in the square of `tab`.
fn click_row(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: &'static str) {
    in_square(h, cx, tab, |s, cx| s.click(id, cx));
    drawn(h, cx);
}

/// Opens the address field of the active square, and types `text` in the place of what is there.
fn address(h: &Harness, cx: &mut TestAppContext, text: &str) {
    h.press(cx, "secondary-l", 1);
    h.types(cx, text);
}

/// The address each tab of the desk in front shows, or the service of its conversation.
fn what_shows(h: &Harness, cx: &mut TestAppContext) -> Vec<String> {
    h.update(cx, |w, _| {
        let shows = |tab: &rweb_browser::tab::BrowserTab| match tab.conversation() {
            Some(conversation) => conversation.provider().name().to_owned(),
            None => tab.address().map(|a| a.url()).unwrap_or_default(),
        };
        w.tabs().all().iter().map(shows).collect()
    })
}

#[gpui_kit::test]
async fn the_address_is_selected_as_its_field_opens(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall"]).await;
    let field = |h: &Harness, cx: &mut TestAppContext| {
        let field = field_with_focus(h, cx);
        in_field(h, cx, &field)
    };
    // With its key, with a click and with Enter on the address: what is typed is all there is then.
    for how in 0..3 {
        match how {
            0 => h.press(cx, "secondary-l", 1),
            1 => click_row(&h, cx, tabs[0], "url"),
            _ => {
                tab_to(&h, cx, tabs[0], "url");
                h.press(cx, "enter", 1);
            }
        }
        let url = format!("{ORIGIN}/tall");
        assert_eq!(field(&h, cx), (url.clone(), None, 0..url.len()), "{how}");
        h.types(cx, "x");
        assert_eq!(field(&h, cx), ("x".to_owned(), None, 1..1), "{how}");
        // The key again selects what is typed. A click in the field only moves the caret there.
        h.types(cx, "yz");
        h.press(cx, "secondary-l", 1);
        assert_eq!(field(&h, cx), ("xyz".to_owned(), None, 0..3), "{how}");
        let at = in_square(&h, cx, tabs[0], |s, _| s.find("url-editing").bounds());
        press_at(&h, cx, at.center());
        assert_eq!(field(&h, cx), ("xyz".to_owned(), None, 3..3), "{how}");
        h.press(cx, "escape", 1);
        assert!(!typing(&h, cx, tabs[0]));
    }
}

#[gpui_kit::test]
async fn the_first_press_on_an_address_selects_it_and_the_next_ones_place_the_caret(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    let field = |h: &Harness, cx: &mut TestAppContext| {
        let field = field_with_focus(h, cx);
        in_field(h, cx, &field)
    };
    // Presses in the open field of `tab`, `right` of where its text begins: where the caret is then.
    let press_in = |h: &Harness, cx: &mut TestAppContext, tab, right: f32| {
        let at = in_square(h, cx, tab, |s, _| s.find("url-editing").bounds());
        press_at(h, cx, point(at.left() + px(12. + right), at.center().y));
        let (text, composed, selected) = field(h, cx);
        assert!(
            composed.is_none() && selected.is_empty(),
            "{text}: {selected:?}"
        );
        (text, selected.start)
    };
    for (tab, path) in tabs.iter().copied().zip(["/tall", "/draft"]) {
        // In the header of the other square: it is the active one with that, and its address is selected.
        assert_ne!(active(&h, cx), tab);
        let at = in_square(&h, cx, tab, |s, _| s.find("url").bounds());
        press_at(&h, cx, at.center());
        let url = format!("{ORIGIN}{path}");
        assert_eq!(active(&h, cx), tab);
        assert_eq!(field(&h, cx), (url.clone(), None, 0..url.len()));
        // The second press in the field is one in a text: nothing is selected any more, and what is typed
        // goes in where it was.
        let (_, near) = press_in(&h, cx, tab, 30.);
        let (_, far) = press_in(&h, cx, tab, 90.);
        assert!(0 < near && near < far && far < url.len(), "{near} {far}");
        h.types(cx, "x");
        let with_x = format!("{}x{}", &url[..far], &url[far..]);
        assert_eq!(field(&h, cx), (with_x, None, far + 1..far + 1));
        h.press(cx, "escape", 1);
        assert!(!typing(&h, cx, tab));
        // So is one on another word of an address that is half typed, and of one that did not open.
        for enter in [false, true] {
            let words = "http://shop.test/a one two";
            address(&h, cx, words);
            if enter {
                h.press(cx, "enter", 1);
                assert!(line(&h, cx, tab).unwrap().contains("not an address"));
            }
            assert_eq!(field(&h, cx), (words.to_owned(), None, 26..26));
            let (text, at) = press_in(&h, cx, tab, 60.);
            assert_eq!(text, words);
            assert!(0 < at && at < 20, "{at}");
            h.types(cx, "y");
            let with_y = format!("{}y{}", &words[..at], &words[at..]);
            assert_eq!(field(&h, cx), (with_y, None, at + 1..at + 1));
            h.press(cx, "escape", 1);
        }
        assert!(!typing(&h, cx, tab));
    }
}

#[gpui_kit::test]
async fn an_empty_tab_asks_for_an_address_as_the_user_comes_to_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    // Not at the start of a window that is given an address.
    let h = open(cx, Rc::new(server.clone()));
    let first = active(&h, cx);
    drawn(&h, cx);
    assert!(!typing(&h, cx, first));
    fixture::serve_module(&server);
    fixture::serve_page(&server, "/draft", "/draft", CapabilityMask::EMPTY);
    go(&h, cx, "/draft");
    h.ready(cx).await;
    // Its whole row is its address, to be pressed anywhere.
    stage(&h, cx, StageMove::Open { beside: None });
    let empty = active(&h, cx);
    assert!(typing(&h, cx, empty));
    h.types(cx, "ab");
    let open_at = in_square(&h, cx, empty, |s, _| s.find("url-editing").bounds());
    h.press(cx, "escape", 1);
    assert!(!typing(&h, cx, empty));
    let closed_at = in_square(&h, cx, empty, |s, _| s.find("url").bounds());
    assert!(closed_at.size.width > px(200.));
    assert!(
        (closed_at.right() - open_at.right()).abs() < px(1.),
        "{closed_at:?} {open_at:?}"
    );
    press_at(
        &h,
        cx,
        point(closed_at.right() - px(4.), closed_at.center().y),
    );
    let field = field_with_focus(&h, cx);
    assert!(typing(&h, cx, empty));
    assert_eq!(
        in_field(&h, cx, &field).0,
        "",
        "and nothing of what was typed before"
    );
    // A press in the empty page is none beside the field.
    let page = in_square(&h, cx, empty, |s, _| s.find("page").bounds());
    press_at(&h, cx, page.origin + point(px(9.), px(60.)));
    assert!(typing(&h, cx, empty) && field_with_focus(&h, cx) == field);
    h.press(cx, "escape", 1);

    // From another square, by a press and by a move of the stage, and from another desk.
    click(&h, cx, first, "draft");
    press_at(&h, cx, page.origin + point(px(9.), px(60.)));
    assert!(active(&h, cx) == empty && typing(&h, cx, empty));
    assert!(field_with_focus(&h, cx) == field);
    h.press(cx, "escape", 1);
    for mv in [StageMove::Focus(first), StageMove::Focus(empty)] {
        stage(&h, cx, mv);
    }
    assert!(typing(&h, cx, empty) && field_with_focus(&h, cx) == field);
    h.press(cx, "escape", 1);
    stage(&h, cx, StageMove::AddDesk);
    stage(&h, cx, StageMove::SwitchDesk(0));
    assert!(typing(&h, cx, empty) && field_with_focus(&h, cx) == field);
    assert!(!typing(&h, cx, first));
}

#[gpui_kit::test]
async fn the_address_field_says_what_enter_does_and_does_it(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    // The services here, but for one that is where it really is, and has no key.
    let mut registry = service.registry();
    let default = ProviderRegistry::default();
    registry.set(
        default
            .get(ProviderId::Gemini)
            .expect("it is there")
            .clone(),
    );
    let h = window_with(cx, &server, registry, Rc::new(NoKeys));
    let page = |path: &str| scripted::Answer::frames(&doc_bytes(path, path));
    let results = |words: &str| format!("{}/find?q={words}", service.origin);
    let url = |path: &str| format!("http://localhost:4000{path}");
    let serve = || {
        for path in ["/a", "/b", "/c"] {
            server.answer_url(&url(path), page(path));
        }
        for words in ["tides", "tide%20table"] {
            server.answer_url(&results(words), page("/find"));
        }
    };
    let own = "Searches with your own search, on this computer";
    let gemini = "Asks Gemini, over the internet";
    let no_key = ". Gemini needs a key: set GEMINI_API_KEY";
    let two = "Asks Gemini, over the internet, and Local, on this computer, each in a new square";

    // In an empty tab all of it opens there. On a page an AI service is asked beside it, and in a
    // conversation all of it opens beside, for what the user was told stays.
    enum In {
        Empty,
        Page,
        Talk,
    }
    let cases: Vec<(In, &str, String, Vec<String>)> = vec![
        (
            In::Empty,
            "localhost:4000/a",
            format!("Opens {}", url("/a")),
            vec![url("/a")],
        ),
        (In::Empty, "tides", own.into(), vec![results("tides")]),
        (
            In::Empty,
            "@gemini tides",
            format!("{gemini}{no_key}"),
            vec!["Gemini".into()],
        ),
        (
            In::Page,
            "localhost:4000/a",
            format!("Opens {}", url("/a")),
            vec![url("/a")],
        ),
        (
            In::Page,
            "tide table",
            own.into(),
            vec![results("tide%20table")],
        ),
        (
            In::Page,
            "!search tides",
            own.into(),
            vec![results("tides")],
        ),
        (
            In::Page,
            "@gemini tides",
            format!("{gemini}, in a new square{no_key}"),
            vec![url("/c"), "Gemini".into()],
        ),
        (
            In::Page,
            "@gemini @local tides",
            format!("{two}{no_key}"),
            vec![url("/c"), "Gemini".into(), "Local".into()],
        ),
        (
            In::Talk,
            "localhost:4000/b",
            format!("Opens {}, in a new square", url("/b")),
            vec!["Claude".into(), url("/b")],
        ),
        (
            In::Talk,
            "tides",
            format!("{own}, in a new square"),
            vec!["Claude".into(), results("tides")],
        ),
        (
            In::Talk,
            "@gemini tides",
            format!("{gemini}, in a new square{no_key}"),
            vec!["Claude".into(), "Gemini".into()],
        ),
    ];
    for (place, text, says, then) in cases {
        let what = format!("{text}: {says}");
        serve();
        // One tab alone, on a desk of its own.
        h.new_tab(cx);
        while h.update(cx, |w, _| w.tabs().len()) > 1 {
            h.frame(cx, |w, cx| h.view.update(cx, |b, cx| b.close_tab(0, w, cx)));
        }
        if matches!(place, In::Page) {
            h.update(cx, |w, cx| w.submit("localhost:4000/c", cx));
            h.ready(cx).await;
        }
        if matches!(place, In::Talk) {
            talk(&h, cx, ProviderId::Claude);
        }
        let tab = active(&h, cx);
        // The answer of the one that is asked here.
        let part = text.contains("@local").then(|| service.answers(200));
        let asked = service.asked().len();
        address(&h, cx, text);
        assert_eq!(line(&h, cx, tab), Some(says), "{what}");
        h.press(cx, "enter", 1);
        assert!(!typing(&h, cx, tab), "{what}");
        let says = h.frame(cx, |w, _| w.try_find("url-says").is_some());
        assert!(!says, "{what}");
        assert_eq!(what_shows(&h, cx), then, "{what}");
        let shown = active(&h, cx);
        let talks = h.update(cx, |w, _| w.active().conversation().is_some());
        assert_eq!(shown == tab, then.len() == 1, "{what}");
        if talks {
            // The next question is typed right away.
            let field = question_with_focus(&h, cx).expect("the field of a question");
            h.types(cx, "And");
            assert_eq!(in_field(&h, cx, &field).0, "And", "{what}");
        } else {
            h.ready(cx).await;
        }
        if let Some(part) = part {
            part.send(&chat("At noon."));
            let local = h.update(cx, |w, _| w.tabs().id(2)).expect("a third tab");
            shows(&h, cx, local, "At noon.").await;
            assert_eq!(service.asked().len(), asked + 1);
        } else {
            assert_eq!(service.asked().len(), asked, "{what}");
        }
    }
}

#[gpui_kit::test]
async fn what_the_address_field_does_not_open_stays_in_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall"]).await;
    let tab = tabs[0];
    let requests = server.requests.borrow().len();
    let only = "rweb opens http only from this computer. Try https://example.com/news instead.";
    let color = |h: &Harness, cx: &mut TestAppContext| {
        let height = in_square(h, cx, tab, |s, _| s.find("url-says").bounds().size.height);
        let button = in_square(h, cx, tab, |s, _| s.try_find("url-https").is_some());
        (height, button)
    };
    for (text, why) in [
        ("http://example.com/news", only),
        (
            "file:///etc/passwd",
            "rweb opens web addresses only, not file: addresses.",
        ),
        (
            "https://a.test/b c?token=s",
            "That is not an address rweb can open.",
        ),
        (
            "!search tides",
            "there is no search of your own: set RWEB_SEARCH_URL",
        ),
        (
            "@claude @gemini @gpt @local !g tides",
            "a query goes to at most 4 services, not 5",
        ),
    ] {
        address(&h, cx, text);
        // It says so before, and Enter does nothing else.
        assert_eq!(line(&h, cx, tab).as_deref(), Some(why));
        assert!(!color(&h, cx).1, "{text}");
        h.press(cx, "home", 1);
        h.press(cx, "enter", 1);
        assert_eq!(line(&h, cx, tab).as_deref(), Some(why));
        assert_eq!(color(&h, cx).1, text.starts_with("http://"), "{text}");
        assert_eq!(color(&h, cx).0, px(20.));
        // The caret is behind it, to go on.
        let field = field_with_focus(&h, cx);
        let all = text.len();
        assert_eq!(in_field(&h, cx, &field), (text.to_owned(), None, all..all));
        let refused = |h: &Harness, cx: &mut TestAppContext| {
            h.update(cx, |w, _| {
                matches!(w.active().typing(), Typing::Refused { .. })
            })
        };
        assert!(refused(&h, cx));
        // An edit takes the reason away, and so does Escape, with the field.
        h.press(cx, "backspace", 1);
        assert!(!refused(&h, cx) && typing(&h, cx, tab));
        assert_eq!(in_field(&h, cx, &field).0, text[..all - 1]);
        h.press(cx, "enter", 1);
        h.press(cx, "escape", 1);
        assert!(!typing(&h, cx, tab));
        assert_eq!(line(&h, cx, tab), None);
    }
    assert_eq!(server.requests.borrow().len(), requests);
    assert_eq!(
        h.update(cx, |w, _| (w.tabs().len(), w.has_asked())),
        (1, false)
    );

    // In a small square all of the reason is there, on as many lines as it takes.
    stage(&h, cx, StageMove::Open { beside: None });
    let narrow = active(&h, cx);
    cx.simulate_window_resize(h.window, size(px(760.), px(500.)));
    cx.run_until_parked();
    address(&h, cx, "http://example.com/news");
    h.press(cx, "enter", 1);
    let (row, says) = in_square(&h, cx, narrow, |s, _| {
        (s.find("header").bounds(), s.find("url-says").bounds())
    });
    assert!(says.size.height > px(30.), "{says:?}");
    assert!(says.top() >= row.bottom() && says.right() <= row.right());
    // The button opens what it says, in this square.
    server.answer_url(
        "https://example.com/news",
        scripted::Answer::frames(&doc_bytes("/news", "News")),
    );
    click_row(&h, cx, narrow, "url-https");
    h.ready(cx).await;
    assert_eq!(h.document_title(cx), "News");
    assert!(!typing(&h, cx, narrow) && active(&h, cx) == narrow);

    // Enter with nothing in the field closes it, and one that ends what an input method composes only does
    // that.
    address(&h, cx, "tides");
    let field = field_with_focus(&h, cx);
    h.frame(cx, |w, cx| {
        TestInput::new(handler(&field), w).compose_text(None, " now", None, cx);
    });
    h.press(cx, "enter", 1);
    assert!(typing(&h, cx, narrow));
    assert_eq!(
        in_field(&h, cx, &field),
        ("tides now".to_owned(), None, 9..9)
    );
    h.press(cx, "secondary-a", 1);
    h.press(cx, "backspace", 1);
    assert_eq!(line(&h, cx, narrow), None);
    h.press(cx, "enter", 1);
    assert!(!typing(&h, cx, narrow));
    assert_eq!(h.document_title(cx), "News");

    // One that a program was started with is there to be put right.
    let h = open(cx, Rc::new(server.clone()));
    h.update(cx, |w, cx| w.submit("http://example.com/news", cx));
    let tab = active(&h, cx);
    assert_eq!(line(&h, cx, tab).as_deref(), Some(only));
    let field = field_with_focus(&h, cx);
    h.press(cx, "backspace", 1);
    assert_eq!(in_field(&h, cx, &field).0, "http://example.com/new");
}

#[gpui_kit::test]
async fn what_is_typed_in_an_address_field_tells_nobody(cx: &mut TestAppContext) {
    let service = Service::start();
    let net = Connects::default();
    let registry = service.registry();
    let with = move |w: BrowserWindow, _| w.with_services(registry, Rc::new(Keys));
    let h = open_made(
        cx,
        Rc::new(net.clone()),
        RuntimeLimits::DEFAULT,
        |rt| rt,
        with,
    );
    // The user was at a page of where the search is, and at one whose name is a word.
    let search = format!("{}/a", service.origin);
    for at in [&search, "https://tides/a"] {
        let page = scripted::Answer::frames(&doc_bytes("/a", "A"));
        net.server.answer_url(at, page);
        h.update(cx, |w, cx| w.submit(at, cx));
        h.ready(cx).await;
    }
    let tab = active(&h, cx);
    net.ahead.take();
    for (text, says) in [
        ("tides", "Searches with your own search, on this computer"),
        (
            "tides today",
            "Searches with your own search, on this computer",
        ),
        (
            "!search tides",
            "Searches with your own search, on this computer",
        ),
        (
            "@claude tides",
            "Asks Claude, on this computer, in a new square",
        ),
        (
            "http://tides/a",
            "rweb opens http only from this computer. Try https://tides/a instead.",
        ),
    ] {
        address(&h, cx, text);
        cx.executor().advance_clock(Duration::from_secs(5));
        cx.run_until_parked();
        // The line is there, and nothing went out.
        assert_eq!(line(&h, cx, tab).as_deref(), Some(says));
        assert_eq!(net.ahead.take(), [""; 0], "{text}");
        assert_eq!(net.server.requests.borrow().len(), 2, "{text}");
        assert_eq!(service.asked().len(), 0, "{text}");
        assert!(!h.update(cx, |w, _| w.has_asked()), "{text}");
    }
    // An address the user was at is connected to ahead, as before.
    address(&h, cx, &search);
    assert!(!net.ahead.take().is_empty());
}

/// The entries of the popover that is open, each with its label.
fn offered(h: &Harness, cx: &mut TestAppContext) -> Vec<(String, String)> {
    drawn(h, cx);
    h.frame(cx, |w, _| {
        let elements = w.within("engine-info").elements().into_iter();
        let entries = elements.filter_map(|e| {
            let id = e.path().last()?.to_string();
            let is_one = ["search-", "same-", "beside-", "elsewhere-"];
            let label = e.label()?.to_owned();
            is_one
                .iter()
                .any(|kind| id.starts_with(kind))
                .then_some((id, label))
        });
        entries.collect()
    })
}

/// Opens what the badge of `tab` says.
fn open_badge(h: &Harness, cx: &mut TestAppContext, tab: TabKey) {
    click_row(h, cx, tab, "engine-badge");
    assert!(h.update(cx, |w, _| w.engine_info_open()));
}

const LOCKED: &str = "Locked: nothing new of it goes elsewhere";

#[gpui_kit::test]
async fn a_badge_offers_what_goes_to_another_service(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    // Gemini is where it really is, and has no key here: the others are on this computer.
    let mut registry = service.registry();
    let default = ProviderRegistry::default();
    registry.set(
        default
            .get(ProviderId::Gemini)
            .expect("it is there")
            .clone(),
    );
    let h = window_with(cx, &server, registry, Rc::new(NoKeys));
    let page = |path: &str, title: &str| scripted::Answer::frames(&doc_bytes(path, title));
    let own = format!("{}/find?q=high%20tide", service.origin);
    server.answer_url(&own, page("/find", "Found"));
    server.answer_url(
        "https://kagi.com/search?q=high%20tide",
        page("/search", "Kagi has"),
    );
    h.update(cx, |w, cx| w.submit(&own, cx));
    h.ready(cx).await;
    let results = active(&h, cx);

    // Each other search for the same words, and each AI service beside, with where that is and what it lacks.
    open_badge(&h, cx, results);
    let beside = [
        (
            "beside-claude",
            "Open Claude beside, on this computer, needs a key: set ANTHROPIC_API_KEY",
        ),
        (
            "beside-gemini",
            "Open Gemini beside, over the internet, needs a key: set GEMINI_API_KEY",
        ),
        (
            "beside-chatgpt",
            "Open ChatGPT beside, on this computer, needs a key: set OPENAI_API_KEY",
        ),
        ("beside-local", "Open Local beside, on this computer"),
    ];
    let searches = ["Kagi", "Google", "DuckDuckGo"].map(|name| {
        let says = format!("Search {name}, over the internet, for “high tide”");
        (format!("search-{}", name.to_lowercase()), says)
    });
    let beside = beside.map(|(id, says)| (id.to_owned(), says.to_owned()));
    let all: Vec<_> = searches.into_iter().chain(beside.clone()).collect();
    assert_eq!(offered(&h, cx), all);
    // What it says of the page is still there, before all of them.
    let first = h.frame(cx, |w, _| {
        let popover = w.within("engine-info");
        let close = popover.find("engine-info-close").bounds();
        close.bottom() < popover.find("search-kagi").bounds().top()
    });
    assert!(first);
    // A search looks for the same in this square.
    h.frame(cx, |w, cx| w.click("search-kagi", cx));
    drawn(&h, cx);
    assert!(!h.update(cx, |w, _| w.engine_info_open()));
    h.ready(cx).await;
    assert_eq!(
        (active(&h, cx), h.document_title(cx)),
        (results, "Kagi has".into())
    );
    assert_eq!(h.update(cx, |w, _| w.tabs().len()), 1);

    // Another page has no words to look for. A conversation opens beside it, and nothing is asked.
    server.answer_url("http://localhost:4000/a", page("/a", "A"));
    h.update(cx, |w, cx| w.submit("localhost:4000/a", cx));
    h.ready(cx).await;
    open_badge(&h, cx, results);
    assert_eq!(offered(&h, cx), beside);
    h.frame(cx, |w, cx| w.click("beside-local", cx));
    drawn(&h, cx);
    let talks = active(&h, cx);
    let on_screen = h.update(cx, |w, _| w.tabs().desks().on_screen());
    assert_eq!(on_screen, [results, talks]);
    assert!(!h.update(cx, |w, _| w.has_asked()));
    open_badge(&h, cx, talks);
    assert_eq!(
        offered(&h, cx),
        beside,
        "nothing was asked that could be again"
    );
    h.press(cx, "escape", 1);

    // What it was asked can be asked of the others. It goes there, with the passage if there is one, and
    // nothing of what the user has open.
    let part = service.answers(200);
    h.types(cx, "When?");
    h.press(cx, "enter", 1);
    part.send(&chat("At noon."));
    shows(&h, cx, talks, "At noon.").await;
    open_badge(&h, cx, talks);
    let same = [
        (
            "same-claude",
            "Ask Claude the same, on this computer: “When?”, needs a key: set ANTHROPIC_API_KEY",
        ),
        (
            "same-gemini",
            "Ask Gemini the same, over the internet: “When?”, needs a key: set GEMINI_API_KEY",
        ),
        (
            "same-chatgpt",
            "Ask ChatGPT the same, on this computer: “When?”, needs a key: set OPENAI_API_KEY",
        ),
    ];
    let same = same.map(|(id, says)| (id.to_owned(), says.to_owned()));
    let all: Vec<_> = same.into_iter().chain(beside).collect();
    assert_eq!(offered(&h, cx), all);
    h.frame(cx, |w, cx| w.click("same-gemini", cx));
    drawn(&h, cx);
    let other = active(&h, cx);
    let on_screen = h.update(cx, |w, _| w.tabs().desks().on_screen());
    assert!(on_screen.contains(&talks) && on_screen.contains(&other) && other != talks);
    let missing = Standing::NoKey(NoKey::NotSet("GEMINI_API_KEY"));
    stands(&h, cx, other, missing).await;
    assert_eq!(said(&h, cx, other), "When?\nGemini");
    // The one it came from is asked in the other's place.
    let part = service.answers(200);
    open_badge(&h, cx, other);
    h.frame(cx, |w, cx| w.click("same-local", cx));
    part.send(&chat("Once more."));
    let again = active(&h, cx);
    shows(&h, cx, again, "Once more.").await;
    let messages = serde_json::json!([{ "role": "user", "content": "When?" }]);
    let asked = service.asked();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[1].body["messages"], messages);
}

#[gpui_kit::test]
async fn a_locked_square_offers_nothing_at_its_badge(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    let own = format!("{}/find?q=tide", service.origin);
    let page = scripted::Answer::frames(&doc_bytes("/find", "Found"));
    server.answer_url(&own, page);
    h.update(cx, |w, cx| w.submit(&own, cx));
    h.ready(cx).await;
    let results = active(&h, cx);
    let part = service.answers(200);
    let talks = talk(&h, cx, ProviderId::Local);
    h.types(cx, "When?");
    h.press(cx, "enter", 1);
    part.send(&chat("At noon."));
    shows(&h, cx, talks, "At noon.").await;
    let locked = vec![("elsewhere-locked".to_owned(), LOCKED.to_owned())];
    for tab in [results, talks] {
        // Locked while it is open: what it offered is gone with the next frame.
        open_badge(&h, cx, tab);
        assert!(offered(&h, cx).len() >= 7);
        let lock = StageMove::ToggleLock(tab);
        h.update(cx, |w, cx| w.apply_stage(lock.clone(), cx))
            .expect("it is locked");
        assert_eq!(offered(&h, cx), locked);
        // It says what it is all the same.
        let says = h.frame(cx, |w, _| w.find("engine-info").label().map(str::to_owned));
        assert!(says.is_some_and(|says| !says.is_empty()));
        h.press(cx, "escape", 1);
        stage(&h, cx, lock);
    }
    // Locked between the frame that drew it and the press.
    open_badge(&h, cx, results);
    let (of_pages, tabs) = (
        server.requests.borrow().len(),
        h.update(cx, |w, _| w.tabs().len()),
    );
    let at = h.frame(cx, |w, _| {
        w.within("engine-info")
            .find("search-kagi")
            .bounds()
            .center()
    });
    let view = h.view.clone();
    let clicked = cx.update_window(h.window, |_, w, cx| {
        use gpui_kit::{MouseDownEvent, MouseUpEvent};
        let lock = StageMove::ToggleLock(results);
        view.update(cx, |b, cx| b.apply_stage(lock, cx))
            .expect("it is locked");
        let down = MouseDownEvent {
            position: at,
            click_count: 1,
            ..Default::default()
        };
        let up = MouseUpEvent {
            position: at,
            click_count: 1,
            ..Default::default()
        };
        w.dispatch_event(down.to_platform_input(), cx);
        w.dispatch_event(up.to_platform_input(), cx);
    });
    clicked.expect("the window is open");
    drawn(&h, cx);
    let notice = h.update(cx, |w, _| {
        w.tabs().tab(results).unwrap().notice().map(str::to_owned)
    });
    assert!(notice.is_some_and(|why| why.contains("nothing new of it goes elsewhere")));
    assert_eq!(server.requests.borrow().len(), of_pages);
    assert_eq!(h.update(cx, |w, _| w.tabs().len()), tabs);
    assert_eq!(service.asked().len(), 1);
}

#[gpui_kit::test]
async fn a_badge_is_gone_through_with_the_keyboard_however_small_the_window(
    cx: &mut TestAppContext,
) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let own = format!("{}/find?q=tide", service.origin);
    let page = scripted::Answer::frames(&doc_bytes("/find", "Found"));
    server.answer_url(&own, page);
    h.update(cx, |w, cx| w.submit(&own, cx));
    h.ready(cx).await;
    let tab = active(&h, cx);
    for (width, height) in [(1000., 700.), (330., 260.)] {
        cx.simulate_window_resize(h.window, size(px(width), px(height)));
        cx.run_until_parked();
        open_badge(&h, cx, tab);
        let mut stops = vec!["engine-info-close"];
        stops.extend(["search-kagi", "search-google", "search-duckduckgo"]);
        stops.extend([
            "beside-claude",
            "beside-gemini",
            "beside-chatgpt",
            "beside-local",
        ]);
        // Round, by the first again.
        for id in stops.iter().chain(&stops[..2]) {
            h.press(cx, "down", 1);
            drawn(&h, cx);
            let (focused, seen) = h.frame(cx, |w, _| {
                let popover = w.find("engine-info").bounds();
                let entry = w.within("engine-info").find(*id);
                let at = entry.bounds();
                let seen = at.top() >= popover.top() && at.bottom() <= popover.bottom();
                (entry.focused() == Some(true), seen)
            });
            assert!(focused && seen, "{id} at {width} by {height}");
        }
        h.press(cx, "escape", 1);
        assert!(!h.update(cx, |w, _| w.engine_info_open()));
    }
    open_badge(&h, cx, tab);
    h.press(cx, "shift-tab", 1);
    h.press(cx, "enter", 1);
    drawn(&h, cx);
    assert_eq!(what_shows(&h, cx), [own, "Local".to_owned()]);
}

/// What the user opens from the composer has the keyboard, wherever that was before: they go on in it. Where
/// nothing opens, and with Escape, it is where it was.
#[gpui_kit::test]
async fn the_keyboard_goes_on_in_what_opened(cx: &mut TestAppContext) {
    for start in ["find", "new tab", "pill", "plus"] {
        for asks in [true, false] {
            let (service, server) = (Service::start(), scripted::Server::default());
            let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
            fixture::serve(&server, "/draft", "/draft", CapabilityMask::EMPTY);
            go(&h, cx, "/draft");
            h.ready(cx).await;
            let first = active(&h, cx);
            click(&h, cx, first, "draft");
            let on = |h: &Harness, cx: &mut TestAppContext, key: &str, id: &str| {
                for _ in 0..30 {
                    if ring(h, cx).starts_with(id) {
                        return;
                    }
                    h.press(cx, key, 1);
                }
                panic!("{key} does not come to {id}");
            };
            match start {
                "find" => {
                    h.press(cx, "secondary-f", 1);
                    h.types(cx, "tide");
                }
                "new tab" => act(&h, cx, Box::new(NewTab)),
                _ => on(&h, cx, "f6", "pill-"),
            }
            if start == "plus" {
                on(&h, cx, "tab", "new-tab");
                h.press(cx, "enter", 1);
            } else {
                h.press(cx, "secondary-t", 1);
            }
            assert!(is_open(&h, cx), "{start}");
            let is = match asks {
                true => {
                    service.says(200, &format!("{}{CHAT_END}", chat("At noon.")));
                    h.types(cx, "@local When?");
                    h.press(cx, "enter", 1);
                    let tab = active(&h, cx);
                    shows(&h, cx, tab, "At noon.").await;
                    "question"
                }
                false => {
                    let page = scripted::Answer::frames(&doc_bytes("/a", "A"));
                    server.answer_url("http://localhost:4000/a", page);
                    h.types(cx, "localhost:4000/a");
                    h.press(cx, "enter", 1);
                    h.ready(cx).await;
                    "document"
                }
            };
            assert!(!is_open(&h, cx));
            assert_eq!(ring(&h, cx), is, "from {start}");
        }
    }
    // From the badge of a page as well.
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    fixture::serve(&server, "/draft", "/draft", CapabilityMask::EMPTY);
    go(&h, cx, "/draft");
    h.ready(cx).await;
    h.press(cx, "secondary-f", 1);
    h.types(cx, "tide");
    act(&h, cx, Box::new(ToggleEngineInfo));
    drawn(&h, cx);
    h.frame(cx, |w, cx| w.click("beside-local", cx));
    assert_eq!(ring(&h, cx), "question");
}

/// The line below the address is about what is typed, and no place beside it: a press there leaves that as it
/// is, whichever button it is with.
#[gpui_kit::test]
async fn a_press_on_the_line_below_the_address_ends_no_typing(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    for (text, is_refused) in [("http://example.com/news", true), ("tides", false)] {
        address(&h, cx, text);
        if is_refused {
            h.press(cx, "enter", 1);
        }
        let field = field_with_focus(&h, cx);
        for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
            let line = in_square(&h, cx, tabs[1], |s, _| s.find("url-says").bounds());
            for down in [true, false] {
                mouse(&h, cx, line.center(), button, down);
            }
            assert_eq!(field_with_focus(&h, cx), field, "{text}, {button:?}");
            assert_eq!(in_field(&h, cx, &field).0, text, "{button:?}");
        }
        h.types(cx, "!");
        assert_eq!(in_field(&h, cx, &field).0, format!("{text}!"));
        h.press(cx, "escape", 2);
    }
}

/// The button that opens a refused address with `https` is the next stop after those of the header.
#[gpui_kit::test]
async fn tab_goes_from_a_refused_address_to_what_can_be_done(cx: &mut TestAppContext) {
    for paths in [&["/tall"][..], &["/draft", "/tall"]] {
        let server = scripted::Server::default();
        let (h, tabs) = squares(cx, &server, paths).await;
        let tab = *tabs.last().unwrap();
        address(&h, cx, "http://example.com/news");
        h.press(cx, "enter", 1);
        let has_ring = |h: &Harness, cx: &mut TestAppContext| {
            drawn(h, cx);
            h.frame(cx, |w, _| {
                let at = w.within(("square", tab)).find("url-https").bounds();
                boxes_at(w, at)
                    .iter()
                    .any(|quad| quad.border_color.a > 0.99)
            })
        };
        let mut presses = 0;
        while !has_ring(&h, cx) {
            h.press(cx, "tab", 1);
            presses += 1;
            assert!(presses < 8, "Tab does not come to it");
        }
        let page = scripted::Answer::frames(&doc_bytes("/news", "News"));
        server.answer_url("https://example.com/news", page);
        h.press(cx, "enter", 1);
        h.ready(cx).await;
        assert_eq!(h.document_title(cx), "News");
    }
}

/// The web view of a page that something opens beside does not show where it was once what covered it has
/// closed: it shows with the frame that has its new place.
#[gpui_kit::test]
async fn a_web_view_shows_in_its_new_place_once_something_opened_beside_it(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let page = scripted::Answer::frames(&doc_bytes("/a", "A"));
    server.answer_url("http://localhost:4000/a", page);
    for with_composer in [true, false] {
        let (h, [(tab, view)]) = super::web_views::html_tabs::<1>(cx, &server).await;
        rest(&h, cx);
        let was = view.bounds();
        assert!(view.is_visible());
        let at = match with_composer {
            true => {
                compose(&h, cx);
                h.types(cx, "localhost:4000/a");
                None
            }
            false => {
                open_badge(&h, cx, tab);
                let info = |w: &mut gpui_kit::Window| {
                    w.within("engine-info").find("beside-claude").bounds()
                };
                Some(h.frame(cx, |w, _| info(w).center()))
            }
        };
        drawn(&h, cx);
        assert!(!view.is_visible());
        view.take_calls();
        let hidden = cx.update_window(h.window, |_, w, cx| {
            match at {
                Some(at) => click_at(w, at, 1, cx),
                None => {
                    let enter = gpui_kit::Keystroke::parse("enter").unwrap();
                    w.dispatch_keystroke(enter, cx);
                }
            }
            !view.is_visible()
        });
        assert!(hidden.unwrap(), "composer: {with_composer}");
        rest(&h, cx);
        assert!(view.is_visible() && view.bounds() != was);
        let calls = view.take_calls();
        let shown = calls.iter().filter(|call| **call == Call::SetVisible(true));
        assert_eq!(shown.count(), 1, "{calls:?}");
        assert!(calls.first() != Some(&Call::SetVisible(true)), "{calls:?}");
    }
}
