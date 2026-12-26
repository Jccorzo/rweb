//! Searches and AI services end to end: the browser's own network thread against a service on a
//! loopback port that streams what the test lets go, chunk by chunk, and keeps every request it
//! got, headers and body. In the second half they are asked from a window's tabs (without a window):
//! what opens where, and what of the squares on screen each service is told.

mod service;
mod sites;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::Sender;

use rweb::data::PageData;
use rweb::doc::{DocBlock, Document, InlineSpan};
use rweb::scene::{Camera3d, Scene3dDesc};
use rweb_browser::address::Address;
use rweb_browser::ahead::{MayGo, NotAhead};
use rweb_browser::ai::{
    self, AiConversation, AiError, AiEvent, AiExchange, AiPrompt, AiTurn, AnswerStream, Ask,
    AskRefused, Ending, Piece, Standing,
};
use rweb_browser::desks::{MAX_DESKS, StageEffect, StageMove, StageRefused};
use rweb_browser::flight::FlightDir;
use rweb_browser::guest::FramePhase;
use rweb_browser::net::ThreadedFetcher;
use rweb_browser::providers::{
    AiService, ComposerInput, ComposerRefused, Endpoint, LaunchRefused, LaunchTarget, ProviderId,
    ProviderKind, ProviderRegistry, ProviderSpec, SearchTemplate, vars,
};
use rweb_browser::synthesis::{
    AiSquare, Answerer, ComparedBy, Consensus, ConsensusState, ContextRefused, MAX_SEARCHED_CHARS,
    ScreenSquareSource, Selected, collect_screen_context, select_passage,
};
use rweb_browser::tab::{Finished, Nav, PageView};
use rweb_browser::tabs::{
    Chip, ChipState, Elsewhere, Extent, Followed, Goes, Had, Has, Launched, Moved, NotLaunched,
    Offer, Opens, Place, Quotable, Quotes, Tabs, ToCompare, says_instead,
};
use rweb_browser::urlbar::TypingEvent;
use rweb_browser::web::TabKey;
use rweb_protocol::frame::StreamFlags;
use rweb_protocol::payload::RouteHeader;
use rweb_protocol::{CapabilityMask, Frame, FrameEncoder};
use rweb_runtime::transport::{FetchError, Fetcher, LocalFuture, Request, Response};
use rweb_webview::scripted::ScriptedFactory;
use rweb_webview::{UnlistedHtml, WebFallbackMode};
use service::{CHAT_END, KEY, Keys, NoKeys, Service, chat};
use sites::{Browser, Reply, Site, block_on, settle};

/// Asks `question`, and sends it.
fn ask(c: &mut AiConversation, question: &str, net: &ThreadedFetcher) -> AnswerStream {
    c.ask(AiPrompt::new(question), &Keys, &|_| false)
        .unwrap()
        .send(net)
}

/// Gives the conversation what the stream brings, to its end.
fn finish(c: &mut AiConversation, mut stream: AnswerStream) {
    while let Some(event) = block_on(stream.next()) {
        c.apply(event);
    }
}

fn failure(c: &AiConversation) -> &AiError {
    match c.exchange() {
        AiExchange::Failed { error, .. } => error,
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_answer_arrives_as_the_service_writes_it() {
    let service = Service::start();
    let net = ai::network().unwrap();
    let mut c = service.talk(ProviderId::Local);
    let part = service.answers(200);
    let mut stream = ask(&mut c, "When is high tide?", &net);

    // Each part is there before the next is written, wherever the chunks are cut.
    let first = chat("At **noo");
    let (a, b) = first.split_at(20);
    part.send(a);
    part.send(b);
    assert!(c.apply(block_on(stream.next()).unwrap()));
    assert!(matches!(
        c.exchange(),
        AiExchange::Streaming { partial, .. } if partial == "At **noo"
    ));
    part.send(&chat("n**."));
    assert!(c.apply(block_on(stream.next()).unwrap()));
    let read = c.to_document();
    assert_eq!(read.title.as_deref(), Some("When is high tide?"));
    assert_eq!(
        read.blocks[2],
        DocBlock::paragraph([
            InlineSpan::text("At "),
            InlineSpan::strong("noon"),
            InlineSpan::text("."),
        ])
    );
    part.send(CHAT_END);
    assert!(!c.apply(block_on(stream.next()).unwrap()));
    assert_eq!(block_on(stream.next()), None);
    assert_eq!(c.answer_to_query(), Some("At **noon**."));

    // The next question goes with what was said, and no request with a cookie or a key.
    service.says(200, &format!("{}{CHAT_END}", chat("At six.")));
    let stream = ask(&mut c, "And low tide?", &net);
    finish(&mut c, stream);
    let asked = service.asked();
    assert_eq!(asked[1].target, "/v1/chat/completions");
    assert_eq!(
        asked[1].body["messages"],
        serde_json::json!([
            {"role": "user", "content": "When is high tide?"},
            {"role": "assistant", "content": "At **noon**."},
            {"role": "user", "content": "And low tide?"},
        ])
    );
    assert!(asked.iter().all(|a| a.header("cookie").is_none()));
    assert!(asked.iter().all(|a| !a.holds_the_key()));
    assert_eq!(c.turns().len(), 4);
}

#[test]
fn each_service_gets_its_key_in_its_own_header_and_is_read_in_its_own_format() {
    let service = Service::start();
    let net = ai::network().unwrap();
    for (id, target, header, value, answer) in [
        (
            ProviderId::Claude,
            "/v1/messages",
            "x-api-key",
            KEY.to_owned(),
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Noon.\"}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        ),
        (
            ProviderId::Gemini,
            "/v1beta/models/a-model:streamGenerateContent?alt=sse",
            "x-goog-api-key",
            KEY.to_owned(),
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Noon.\"}]},\"finishReason\":\"STOP\"}]}\r\n\r\n",
        ),
        (
            ProviderId::ChatGpt,
            "/v1/chat",
            "authorization",
            format!("Bearer {KEY}"),
            "data: {\"choices\":[{\"delta\":{\"content\":\"Noon.\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
        ),
    ] {
        service.says(200, answer);
        let mut c = service.talk(id);
        let stream = ask(&mut c, "When?", &net);
        finish(&mut c, stream);
        assert_eq!(c.answer_to_query(), Some("Noon."), "{id:?}");
        let asked = service.asked().pop().unwrap();
        assert_eq!(asked.target, target);
        assert_eq!(asked.header(header), Some(value.as_str()));
        let holding = asked.headers.iter().filter(|(_, v)| v.contains(KEY));
        assert_eq!(holding.count(), 1);
        assert!(!asked.body.to_string().contains(KEY));
        assert!(!format!("{c:?}").contains(KEY));
    }
}

#[test]
fn a_question_and_its_key_go_nowhere_else() {
    let elsewhere = Service::start();
    let service = Service::start();
    let net = ai::network().unwrap();
    // To another origin, and to another place of its own.
    for to in [format!("{}/v1/messages", elsewhere.origin), "/v2".into()] {
        for status in [301, 302, 303, 307, 308] {
            drop(service.reply(status, Some(to.clone())));
            let mut c = service.talk(ProviderId::Claude);
            let stream = ask(&mut c, "When?", &net);
            finish(&mut c, stream);
            assert_eq!(failure(&c), &AiError::Redirected);
        }
    }
    assert_eq!(elsewhere.asked().len(), 0);
    let asked = service.asked();
    assert_eq!(asked.len(), 10);
    assert!(asked.iter().all(|a| a.target == "/v1/messages"));
}

#[test]
fn without_a_key_nothing_is_sent() {
    let service = Service::start();
    let net = ai::network().unwrap();
    let mut c = service.talk(ProviderId::Gemini);
    let refused = c
        .ask(AiPrompt::new("When?"), &NoKeys, &|_| false)
        .unwrap_err();
    assert_eq!(
        refused.to_string(),
        "Gemini needs a key: set GEMINI_API_KEY"
    );
    assert!(matches!(c.exchange(), AiExchange::Unconfigured { .. }));
    // With one the question is asked: the first request the service gets.
    service.says(
        200,
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Noon.\"}]},\"finishReason\":\"STOP\"}]}\n\n",
    );
    let stream = c.retry(&Keys, &|_| false).unwrap().send(&net);
    finish(&mut c, stream);
    assert_eq!(service.asked().len(), 1);
    assert_eq!(c.answer_to_query(), Some("Noon."));
}

#[test]
fn an_error_says_what_the_service_said_and_never_the_key() {
    let service = Service::start();
    let net = ai::network().unwrap();
    let fails = |status, body: &str| {
        service.says(status, body);
        let mut c = service.talk(ProviderId::ChatGpt);
        let stream = ask(&mut c, "When?", &net);
        finish(&mut c, stream);
        let shown = format!("{c:?}{}{:?}", failure(&c), c.to_document());
        assert!(!shown.contains(KEY), "{shown}");
        failure(&c).to_string()
    };
    assert_eq!(
        fails(
            429,
            "{\"error\":{\"type\":\"rate_limit_error\",\"message\":\"Slow\\n down.\"}}"
        ),
        "the service answered 429: Slow  down"
    );
    assert_eq!(fails(500, "<html>"), "the service answered 500");
    assert_eq!(
        fails(400, &format!("{{\"error\":{{\"message\":\"bad {KEY}\"}}}}")),
        "the service answered 400: bad …"
    );
    // What it says of a key can hold a part of one.
    assert_eq!(
        fails(
            401,
            "{\"error\":{\"message\":\"wrong key: key-of-***1234\"}}"
        ),
        "the service did not take the key in OPENAI_API_KEY"
    );
    assert_eq!(
        fails(
            200,
            &format!("data: {{\"error\":{{\"message\":\"over {KEY}\"}}}}\n\n")
        ),
        "the service broke the answer off: over …"
    );
    assert_eq!(fails(200, &chat("At")), "the answer stopped before its end");
    // No more of an error is read than is needed, and no more shown than a line.
    let long = "a".repeat(1000);
    let said = fails(400, &format!("{{\"error\":{{\"message\":\"{long}\"}}}}"));
    assert!(said.len() < 400 && said.ends_with('…'), "{said}");
    assert_eq!(
        fails(400, &format!("{{\"error\":\"{}\"}}", "a".repeat(100_000))),
        "the service answered 400"
    );
}

#[test]
fn a_key_that_a_service_writes_so_that_it_does_not_look_like_one_goes_to_no_other() {
    let (a, b) = KEY.split_at(7);
    for written in [format!("{a}\u{200b}{b}"), format!("{a}**{b}**")] {
        let mut w = Asking::new();
        let first = w.talk(ProviderId::ChatGpt);
        let answer = format!("It is {written}.");
        w.ask(first, AiPrompt::new("What did I send?"), &answer);
        let second = w.talk(ProviderId::Local);
        w.follow_up(second, "What is said there?", "A key.");
        let sent = w.sent_since(1);
        assert!(sent.contains("It is …") && !sent.contains(KEY), "{sent}");
    }
}

#[test]
fn a_key_that_a_service_writes_in_its_answer_goes_no_further() {
    let service = Service::start();
    let net = ai::network().unwrap();
    let mut c = service.talk(ProviderId::ChatGpt);
    let part = service.answers(200);
    let mut stream = ask(&mut c, "What did I send?", &net);
    let (a, b) = KEY.split_at(7);
    part.send(&chat(&format!("It is {a}")));
    c.apply(block_on(stream.next()).unwrap());
    assert!(matches!(
        c.exchange(),
        AiExchange::Streaming { partial, .. } if partial == "It is "
    ));
    part.send(&chat(&format!("{b}.")));
    part.send(CHAT_END);
    finish(&mut c, stream);
    assert_eq!(c.answer_to_query(), Some("It is …."));

    // Not with the next question, and not to another service that is told of this conversation.
    service.says(200, &format!("{}{CHAT_END}", chat("Yes.")));
    let stream = ask(&mut c, "And?", &net);
    finish(&mut c, stream);
    let context = collect_screen_context(2, &[ScreenSquareSource::conversation(1, "It", &c)]);
    service.says(200, &format!("{}{CHAT_END}", chat("Yes.")));
    let mut other = service.talk(ProviderId::Local);
    let prompt = AiPrompt::new("What is it?").with(context.sources);
    let stream = other.ask(prompt, &Keys, &|_| false).unwrap().send(&net);
    finish(&mut other, stream);
    let bodies: Vec<_> = service.asked().iter().map(|a| a.body.to_string()).collect();
    assert_eq!(bodies.len(), 3);
    assert!(bodies[1..].iter().all(|b| b.contains("It is ….")));
    assert!(!bodies.iter().any(|b| b.contains(KEY)), "{bodies:?}");
}

#[test]
fn a_service_that_is_not_there_is_an_error() {
    let origin = Service::start().origin;
    let mut registry = ProviderRegistry::default();
    let kind = ProviderKind::LocalAi {
        endpoint: Endpoint::parse(&format!("{origin}/v1/chat/completions")).unwrap(),
        model: "a-model".into(),
    };
    registry.set(ProviderSpec::new(ProviderId::Local, kind).unwrap());
    let mut c = AiConversation::new(registry.get(ProviderId::Local).unwrap().ai().unwrap());
    let stream = ask(&mut c, "When?", &ai::network().unwrap());
    finish(&mut c, stream);
    assert!(matches!(failure(&c), AiError::Network(_)));
}

#[test]
fn an_answer_that_is_stopped_or_overtaken_ends_its_request() {
    let service = Service::start();
    let net = ai::network().unwrap();
    let mut c = service.talk(ProviderId::Local);
    let first = service.answers(200);
    let mut old = ask(&mut c, "When?", &net);
    first.send(&chat("At"));
    assert!(c.apply(block_on(old.next()).unwrap()));
    // The next question overtakes it: what the old stream still brings is dropped.
    let second = service.answers(200);
    let mut new = ask(&mut c, "Where?", &net);
    first.send(&chat(" noon"));
    let late = block_on(old.next()).unwrap();
    assert!(matches!(&late, AiEvent::Text { text, .. } if text == " noon"));
    assert!(!c.apply(late));
    // Dropping the stream ends the request: the service's connection closes.
    drop(old);
    block_on(first.0.closed());
    second.send(&chat("At the pier"));
    assert!(c.apply(block_on(new.next()).unwrap()));
    c.stop();
    drop(new);
    block_on(second.0.closed());
    assert_eq!(c.exchange(), &AiExchange::Idle);
    let answer = |text: &str| AiTurn::Answer {
        text: text.into(),
        ending: Ending::Stopped,
    };
    assert_eq!(c.turns()[1], answer("At"));
    assert_eq!(c.turns()[3], answer("At the pier"));
}

#[test]
fn an_answer_past_the_bound_is_kept_as_far_as_it_goes() {
    let service = Service::start();
    let net = ai::network().unwrap();
    let mut c = service.talk(ProviderId::Local);
    let part = service.answers(200);
    let mut stream = ask(&mut c, "When?", &net);
    let chunk = chat(&"é".repeat(32 * 1024));
    let mut sent = 0;
    loop {
        part.send(&chunk);
        sent += 1;
        let mut takes = true;
        // A chunk of the body can be several of the network's; its text comes with the last.
        if let Some(event) = block_on(stream.next()) {
            takes = c.apply(event);
        }
        if !takes {
            break;
        }
        assert!(sent < 10, "it never ends");
    }
    drop(stream);
    block_on(part.0.closed());
    let AiTurn::Answer { text, ending } = &c.turns()[1] else {
        panic!()
    };
    assert_eq!((text.len(), *ending), (ai::MAX_TURN_BYTES, Ending::TooLong));
}

#[test]
fn a_question_goes_with_the_squares_the_user_left_open_to_it() {
    let service = Service::start();
    let net = ai::network().unwrap();
    let registry = service.registry();
    // Typed with two prefixes: a search opens as a page, and a conversation starts.
    let Ok(ComposerInput::Launch(launch)) =
        ComposerInput::parse("!search @claude which hat & coat?", &[])
    else {
        panic!()
    };
    let targets: Vec<_> = launch
        .providers()
        .iter()
        .map(|id| registry.target(*id, launch.query()).unwrap())
        .collect();
    let [LaunchTarget::Results(results), LaunchTarget::Ask(claude)] = &targets[..] else {
        panic!("{targets:?}")
    };
    assert_eq!(
        results.url(),
        format!("{}/find?q=which%20hat%20%26%20coat%3F", service.origin)
    );

    let squares = [
        ScreenSquareSource::new(1, "Hats", "https://hats.test/all?session=1", || {
            "A felt hat, 12".into()
        }),
        ScreenSquareSource::new(2, "Bank", "https://bank.test/", || {
            unreachable!("it is locked")
        })
        .locked(|id| id == 2),
        ScreenSquareSource::new(3, "News", "https://news.test/", || {
            unreachable!("it is muted")
        })
        .muted(|id| id == 3),
        ScreenSquareSource::new(4, "The conversation", "", || unreachable!("it asks")),
    ];
    let context = collect_screen_context(4, &squares);
    assert_eq!(context.excluded_locked, ["Bank"]);
    assert_eq!(context.muted_titles, ["News"]);
    let mut c = AiConversation::new(claude.clone());
    service.says(200, "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"The felt one.\"}}\n\ndata: {\"type\":\"message_stop\"}\n\n");
    let prompt = AiPrompt::new(launch.query()).with(context.sources);
    let stream = c.ask(prompt, &Keys, &|_| false).unwrap().send(&net);
    finish(&mut c, stream);
    let sent = service.asked()[0].body.to_string();
    for part in [
        "which hat & coat?",
        "A felt hat, 12",
        "https://hats.test/all",
    ] {
        assert!(sent.contains(part), "{part}: {sent}");
    }
    for part in ["session=1", "Bank", "bank.test", "News", "news.test"] {
        assert!(!sent.contains(part), "{part}: {sent}");
    }

    // A passage of an open square is asked about; of a locked one it is not, and nothing is sent.
    assert_eq!(
        select_passage(&squares[1], "the balance"),
        Err(ContextRefused::SquareLocked)
    );
    service.says(200, &format!("{}{CHAT_END}", chat("Wool.")));
    let mut c = service.talk(ProviderId::Local);
    let prompt = select_passage(&squares[0], "felt hat").unwrap().asked("");
    let stream = c.ask(prompt, &NoKeys, &|_| false).unwrap().send(&net);
    finish(&mut c, stream);
    assert_eq!(c.answer_to_query(), Some("Wool."));
    assert_eq!(service.asked().len(), 2);
}

#[test]
fn what_two_services_answered_is_compared_by_a_third() {
    let service = Service::start();
    let net = ai::network().unwrap();
    let mut answers = Vec::new();
    for (id, body) in [
        (
            ProviderId::ChatGpt,
            format!("{}{CHAT_END}", chat("High tide is at noon. Bring a hat.")),
        ),
        (
            ProviderId::Gemini,
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"High tide is at noon. Leave early.\"}]},\"finishReason\":\"STOP\"}]}\n\n".to_owned(),
        ),
    ] {
        service.says(200, &body);
        let mut c = service.talk(id);
        let stream = ask(&mut c, "When is high tide?", &net);
        finish(&mut c, stream);
        answers.push(c);
    }
    let squares: Vec<_> = answers
        .iter()
        .zip(1..)
        .map(|(conversation, id)| AiSquare::new(id, conversation, |_| false))
        .collect();
    let mut consensus = Consensus::default();
    // Nothing is sent for the browser's own.
    assert!(consensus.open(&squares));
    let own = consensus.state().clone();
    let ConsensusState::Open { summary, .. } = &own else {
        panic!("{own:?}")
    };
    assert_eq!(summary.by, ComparedBy::Words);
    assert_eq!(summary.shared, ["High tide is at noon."]);
    assert_eq!(summary.differing.len(), 2);
    assert_eq!(service.asked().len(), 2);

    let registry = service.registry();
    let preferred = registry.get(registry.ai()).and_then(|s| s.ai()).unwrap();
    let part = service.answers(200);
    let ask = consensus
        .ask(&squares, preferred.clone(), &Keys, &|_| false)
        .unwrap();
    let mut stream = ask.send(&net);
    part.send(&chat("## Shared\n- Noon.\n"));
    assert!(consensus.apply(block_on(stream.next()).unwrap()));
    assert!(matches!(consensus.state(), ConsensusState::Loading { .. }));
    part.send(&chat("## Different\n- Gemini: leave early\n"));
    part.send(CHAT_END);
    while let Some(event) = block_on(stream.next()) {
        consensus.apply(event);
    }
    let ConsensusState::Open { summary, .. } = consensus.state() else {
        panic!("{:?}", consensus.state())
    };
    assert_eq!(summary.by, ComparedBy::Provider(ProviderId::Local));
    assert_eq!(summary.shared, ["Noon."]);
    let by = summary.differing[0].by.map(|by| by.to_string());
    assert_eq!(by.as_deref(), Some("Gemini"));
    let sent = service.asked()[2].body.to_string();
    assert!(sent.contains("Bring a hat.") && sent.contains("Leave early."));

    // One that fails leaves the browser's own, and says why.
    service.says(503, "");
    let ask = consensus
        .ask(&squares, preferred, &Keys, &|_| false)
        .unwrap();
    let mut stream = ask.send(&net);
    while let Some(event) = block_on(stream.next()) {
        consensus.apply(event);
    }
    let ConsensusState::Open { summary, .. } = consensus.state() else {
        panic!("{:?}", consensus.state())
    };
    assert_eq!(summary.by, ComparedBy::Words);
    let instead = summary.instead.as_ref().map(ToString::to_string);
    assert_eq!(instead.as_deref(), Some("Local answered with error 503"));
}

// --- Asking in a window's tabs -----------------------------------------------------------------

/// A window's tabs without a window: the pages of a site, the stand-in for the services, and a web
/// search of the user's own, whose results are at `/find` of the site.
struct Asking {
    service: Service,
    site: Site,
    net: Rc<dyn Fetcher>,
    registry: ProviderRegistry,
    surfaces: ScriptedFactory,
    tabs: Tabs,
}

impl Asking {
    /// With services that are all on this computer.
    fn new() -> Self {
        Self::with(Service::registry)
    }

    /// With services that are reached over the internet, but for the one that is on this computer.
    fn away() -> Self {
        Self::with(Service::registry_away)
    }

    fn with(registry: impl Fn(&Service) -> ProviderRegistry) -> Self {
        let (service, site) = (Service::start(), Site::start("127.0.0.1"));
        let mut registry = registry(&service);
        let template = SearchTemplate::parse(&site.url("/find?q={q}")).unwrap();
        let search = ProviderKind::WebSearch { template };
        registry.set(ProviderSpec::new(ProviderId::Custom, search).unwrap());
        let surfaces = ScriptedFactory::new();
        Self {
            tabs: Browser::scripted(&surfaces).tabs(),
            net: service.network(),
            service,
            site,
            registry,
            surfaces,
        }
    }

    /// Has the site answer `path` with a document that says `text` and links to `links`.
    fn has(&self, path: &str, text: &str, links: &[&str]) {
        self.site.answer(path, Self::says(path, text, links));
    }

    fn says(path: &str, text: &str, links: &[&str]) -> Reply {
        let spans = links.iter().map(|to| InlineSpan::link(*to, *to));
        let spans = std::iter::once(InlineSpan::text(text)).chain(spans);
        let page = Document::new().block(DocBlock::paragraph(spans));
        Reply::frames(sites::data_page(path, page))
    }

    /// Has tab `tab` go to `path`, which says `text`, and the site not answer before the test lets it.
    fn on_its_way(&mut self, tab: TabKey, path: &str, text: &str) -> (Nav, Sender<()>) {
        let hold = self.site.answer_later(path, Self::says(path, text, &[]));
        let page = self.tabs.tab_mut(tab).unwrap();
        (page.follow_link(path).unwrap(), hold)
    }

    /// Opens a page that says `text` at `target`, beside what is there: its tab.
    fn page(&mut self, target: &str, text: &str) -> TabKey {
        self.has(target.split('?').next().unwrap(), text, &[]);
        self.visit(target)
    }

    /// Opens `target` of the site beside what is there: its tab.
    fn visit(&mut self, target: &str) -> TabKey {
        let address = Address::parse(&self.site.url(target)).unwrap();
        let opened = self.tabs.open(address, Place::Beside).unwrap();
        self.load(&opened)
    }

    /// Has tab `tab` fetch the page at `path`, `data`, ahead of a link to it, and the site answer the same
    /// when it is gone to.
    fn fetches_ahead(&mut self, tab: TabKey, path: &str, data: &PageData) {
        let mut ahead = FrameEncoder::new(StreamFlags::FRAME_ONLY);
        let header = RouteHeader {
            target: path.into(),
            capabilities: CapabilityMask::EMPTY,
        };
        ahead.push(&Frame::RouteHeader(header)).unwrap();
        let bytes = sites::frames::compress(&data.encode().unwrap());
        ahead.push(&Frame::Document(bytes)).unwrap();
        self.site
            .answer(path, Reply::frames(ahead.finish().unwrap()));
        block_on(self.tabs.tab(tab).unwrap().fetch_ahead(path).unwrap());
        let whole = sites::frames::data_page(path, data);
        self.site.answer(path, Reply::frames(whole));
    }

    /// Loads the pages of what was opened: the first of its tabs.
    fn load(&mut self, opened: &Launched) -> TabKey {
        for (tab, target) in &opened.opens {
            if let LaunchTarget::Results(address) = target {
                let page = self.tabs.tab_mut(*tab).unwrap();
                let nav = page.open(address.clone());
                settle(page, nav);
            }
        }
        opened.opens[0].0
    }

    /// Opens what `text` asks for, typed for the user's web search.
    fn type_in(&mut self, text: &str, place: Place) -> Result<Launched, NotLaunched> {
        match ComposerInput::parse(text, &[self.registry.search()]).unwrap() {
            ComposerInput::Launch(launch) => self.tabs.launch(&launch, place, &self.registry),
            ComposerInput::Open(address) => self.tabs.open(address, place),
        }
    }

    fn ai(&self, id: ProviderId) -> AiService {
        self.registry.get(id).and_then(|s| s.ai()).unwrap()
    }

    /// Opens an empty conversation with service `id` beside what is there: its tab.
    fn talk(&mut self, id: ProviderId) -> TabKey {
        let opened = self.tabs.open_ai_beside(None, self.ai(id)).unwrap();
        opened.opens[0].0
    }

    /// Sends `ask` of tab `tab`, which the service answers with `answer`.
    fn hear(&mut self, tab: TabKey, ask: Ask, answer: &str) {
        self.service
            .says(200, &format!("{}{CHAT_END}", chat(answer)));
        let mut stream = ask.send(&*self.net);
        while let Some(event) = block_on(stream.next()) {
            self.tabs.apply_answer(tab, event);
        }
    }

    /// Asks `prompt` in tab `tab`, which is answered with `answer`.
    fn ask(&mut self, tab: TabKey, prompt: AiPrompt, answer: &str) {
        let ask = self.tabs.ask(tab, prompt, &Keys).unwrap();
        self.hear(tab, ask, answer);
    }

    /// Asks `text` in tab `tab` with the other squares, which is answered with `answer`: the squares
    /// that had nothing to read.
    fn follow_up(&mut self, tab: TabKey, text: &str, answer: &str) -> Vec<TabKey> {
        let (ask, unread) = self.tabs.follow_up(tab, text, &Keys).unwrap();
        self.hear(tab, ask, answer);
        unread.into_iter().map(|(square, _)| square).collect()
    }

    /// The question about passage `quote` of tab `tab` when the user types nothing.
    fn passage(&self, tab: TabKey, quote: &str) -> AiPrompt {
        let passage = self.tabs.passage(tab, || quote.into());
        passage.unwrap().asked("")
    }

    /// Has passage `quote` of tab `of` wait in the conversation of tab `tab`.
    fn waits(&mut self, tab: TabKey, of: TabKey, quote: &str) {
        let passage = self.tabs.passage(of, || quote.into()).unwrap();
        self.tabs.have_wait(tab, Some(passage));
    }

    /// The passage that waits in the conversation of tab `tab`, and whether it goes.
    fn waiting(&self, tab: TabKey) -> Option<(&str, ChipState)> {
        let waits = self.tabs.passage_that_waits(tab);
        waits.map(|(passage, state)| (passage.text(), state))
    }

    /// Closes `tab` and has it again: what it is by now.
    fn has_again(&mut self, tab: TabKey) -> TabKey {
        self.go(StageMove::Close(tab));
        let mv = self.tabs.to_reopen().expect("it was closed");
        self.go(mv);
        let now = self.active();
        assert_ne!(now, tab);
        let page = self.tabs.tab_mut(now).unwrap();
        if let Some(nav) = page.reopen() {
            settle(page, nav);
        }
        now
    }

    /// Has all of `tabs` on the stage, as a user pulls them there.
    fn on_stage(&mut self, tabs: &[TabKey]) {
        for tab in tabs {
            if !self.squares().contains(tab) {
                self.pull(*tab);
            }
        }
    }

    fn go(&mut self, mv: StageMove) -> Vec<StageEffect> {
        self.tabs.apply(mv).unwrap()
    }

    /// Empties the stage of a desk that has one tab, which is in the bar then: another was opened for that,
    /// and closed there. It is that one tab.
    fn empty_stage(&mut self) -> TabKey {
        let tab = self.active();
        self.go(StageMove::OpenGroup(1));
        let other = self.active();
        self.go(StageMove::Solo(tab));
        self.go(StageMove::DockToBar(tab));
        self.go(StageMove::Close(other));
        assert_eq!((self.active(), self.squares()), (tab, vec![]));
        tab
    }

    /// Presses the chip of `square` below the conversation of `reader`: how it stands then.
    fn press(&mut self, reader: TabKey, square: TabKey) -> ChipState {
        self.press_drawn(reader, square, |_| {})
    }

    /// Presses the chip of `square` as it was before `meanwhile` was done: how it stands then.
    fn press_drawn(
        &mut self,
        reader: TabKey,
        square: TabKey,
        meanwhile: impl FnOnce(&mut Self),
    ) -> ChipState {
        let chips = self.tabs.chips(reader, &[]);
        let chip = chips.into_iter().find(|c| c.tab == square).unwrap();
        meanwhile(self);
        self.tabs.press_chip(reader, &chip);
        self.state(reader, square)
    }

    /// Goes to `path` in the square of tab `tab`, which says `text` there.
    fn go_to(&mut self, tab: TabKey, path: &str, text: &str) {
        self.has(path.split('?').next().unwrap(), text, &[]);
        let address = Address::parse(&self.site.url(path)).unwrap();
        let page = self.tabs.tab_mut(tab).unwrap();
        let nav = page.open(address);
        settle(page, nav);
    }

    /// Brings `tab` back from the bar.
    fn pull(&mut self, tab: TabKey) {
        let (drop, ratio) = (None, None);
        self.go(StageMove::PullToStage { tab, drop, ratio });
    }

    fn leave_out(&mut self, reader: TabKey, square: TabKey) {
        self.go(StageMove::ToggleContext { reader, square });
    }

    /// Follows link `href` of tab `tab`, and loads it: the square it opened in.
    fn follow(&mut self, tab: TabKey, href: &str, split: bool) -> TabKey {
        let followed = self.tabs.follow(tab, href, split, &self.registry).unwrap();
        let (tab, nav) = match followed {
            Followed::Here(nav) => (tab, nav),
            Followed::Moved(moved) => {
                // It loads when all else is done, and once.
                let (last, before) = moved.effects.split_last().unwrap();
                let loads = |e: &StageEffect| matches!(e, StageEffect::Navigate { .. });
                assert!(!before.iter().any(loads), "{moved:?}");
                let StageEffect::Navigate { tab, link } = last else {
                    panic!("{moved:?}")
                };
                (
                    *tab,
                    self.tabs.tab_mut(*tab).unwrap().open_link(link.clone()),
                )
            }
        };
        settle(self.tabs.tab_mut(tab).unwrap(), nav);
        tab
    }

    /// The bodies of the requests the services got after the first `before`.
    ///
    /// The addresses of pages are in it, with the port of the test's own server: a number that is not to be in it
    /// has to be one that no port is a part of.
    fn sent_since(&self, before: usize) -> String {
        let asked = self.service.asked();
        asked[before..].iter().map(|a| a.body.to_string()).collect()
    }

    /// What service `id` gets when it is asked to compare the answers on screen.
    fn to_compare(&self, id: ProviderId) -> Option<ToCompare> {
        self.tabs.to_compare(&self.ai(id))
    }

    /// The user reads what service `id` gets to compare the answers on screen, and has it do that.
    fn compare(&self, consensus: &mut Consensus, id: ProviderId) -> Option<Ask> {
        let told = self.to_compare(id)?;
        let service = self.ai(id);
        self.tabs.ask_to_compare(consensus, service, &told, &Keys)
    }

    /// Sends `ask`, which the service answers with nothing: what it got.
    fn sent_with(&mut self, ask: Ask) -> String {
        let before = self.service.asked().len();
        self.service.says(200, CHAT_END);
        let mut stream = ask.send(&*self.net);
        while block_on(stream.next()).is_some() {}
        self.sent_since(before)
    }

    fn state(&self, reader: TabKey, square: TabKey) -> ChipState {
        let chips = self.tabs.chips(reader, &[]);
        chips.iter().find(|c| c.tab == square).unwrap().state
    }

    fn squares(&self) -> Vec<TabKey> {
        self.tabs.desks().current().squares()
    }

    fn active(&self) -> TabKey {
        self.tabs.desks().current().active().unwrap()
    }

    fn path(&self, tab: TabKey) -> &str {
        let address = self.tabs.tab(tab).unwrap().address();
        address.map_or("", |a| a.path.as_str())
    }
}

/// A selection that nobody may read.
fn unread() -> String {
    panic!("the selection was read")
}

#[test]
fn a_query_for_several_services_opens_a_square_for_each_and_docks_the_rest() {
    let mut w = Asking::new();
    let pages = [w.page("/a", "a"), w.page("/b", "b")];
    let opened = w.type_in("@gpt !search @local high tide", Place::Beside);
    let opened = opened.unwrap();
    let tabs: Vec<_> = opened.opens.iter().map(|(tab, _)| *tab).collect();
    assert_eq!(w.squares(), tabs);
    assert_eq!(w.active(), tabs[0]);
    let targets: Vec<_> = opened
        .opens
        .iter()
        .map(|(_, target)| target.clone())
        .collect();
    let results = Address::parse(&w.site.url("/find?q=high%20tide")).unwrap();
    assert_eq!(
        targets,
        [
            LaunchTarget::Ask(w.ai(ProviderId::ChatGpt)),
            LaunchTarget::Results(results),
            LaunchTarget::Ask(w.ai(ProviderId::Local)),
        ]
    );
    // The conversations are there and empty; the others flew to the bar and are what they were.
    let conversation = |tab| w.tabs.tab(tab).unwrap().conversation();
    let first = conversation(tabs[0]).unwrap();
    assert_eq!(
        (first.provider(), first.turns().len()),
        (ProviderId::ChatGpt, 0)
    );
    assert!(conversation(tabs[1]).is_none() && conversation(tabs[2]).is_some());
    assert_eq!(
        opened.moved.flights,
        pages.map(|tab| (tab, FlightDir::ToBar))
    );
    let effects: Vec<_> = pages
        .map(StageEffect::FlyToBar)
        .into_iter()
        .chain(tabs.iter().copied().map(StageEffect::Opened))
        .collect();
    assert_eq!(opened.moved.effects, effects);
    assert_eq!(pages.map(|tab| w.path(tab)), ["/a", "/b"]);
    assert!(w.service.asked().is_empty(), "opening asks nobody");
}

#[test]
fn a_blank_tab_is_used_and_not_left_behind() {
    // One target opens in it.
    let mut w = Asking::new();
    let blank = w.active();
    let opened = w.type_in("@local high tide", Place::Beside).unwrap();
    assert_eq!((opened.opens[0].0, opened.moved), (blank, Moved::default()));
    assert!(w.tabs.active().conversation().is_some());
    // A conversation is not blank, though it was asked nothing, nor is a tab whose page went away.
    w.has("/find", "Results", &[]);
    let opened = w.type_in("tide", Place::Beside).unwrap();
    let results = w.load(&opened);
    assert_eq!(opened.moved.effects, [StageEffect::Opened(results)]);
    assert_eq!(w.squares(), [blank, results]);
    w.tabs.active_mut().close();
    let opened = w.type_in("@local tide", Place::Beside).unwrap();
    assert_ne!(opened.opens[0].0, results);

    // Several take the place of one: it is gone, and does not fly to a bar it is not in.
    let mut w = Asking::new();
    let page = w.page("/a", "a");
    w.go(StageMove::Open { beside: None });
    let blank = w.active();
    let opened = w.type_in("@local @gpt high tide", Place::Beside).unwrap();
    assert!(w.tabs.tab(blank).is_none());
    let desk: Vec<_> = w.tabs.desks().current().tabs().collect();
    assert_eq!(desk, [page, opened.opens[0].0, opened.opens[1].0]);
    let closed = StageEffect::Closed {
        tab: blank,
        index: 1,
    };
    assert_eq!(opened.moved.effects.last(), Some(&closed));
    assert_eq!(opened.moved.flights, [(page, FlightDir::ToBar)]);

    // It is in the bar while the stage is empty: one opens in it there, and several close it.
    let mut w = Asking::new();
    let blank = w.empty_stage();
    let opened = w.type_in("@local high tide", Place::Beside).unwrap();
    assert_eq!(opened.moved.effects, [StageEffect::FlyToStage(blank)]);
    assert_eq!((w.squares(), w.tabs.len()), (vec![blank], 1));
    let mut w = Asking::new();
    w.empty_stage();
    let opened = w.type_in("@local @gpt tide", Place::Beside).unwrap();
    assert_eq!((w.tabs.len(), opened.opens.len()), (2, 2));
}

#[test]
fn a_launch_that_is_refused_changes_nothing() {
    let mut w = Asking::new();
    w.page("/a", "a");
    // The second of the services is not there.
    let before = w.tabs.desks().clone();
    let without = ProviderRegistry::default();
    let typed = ComposerInput::parse("@local !search tide", &[]);
    let Ok(ComposerInput::Launch(launch)) = typed else {
        panic!("{typed:?}")
    };
    for place in [Place::Beside, Place::Here(w.active()), Place::FreshDesk] {
        let refused = w.tabs.launch(&launch, place, &without).unwrap_err();
        let not_offered = LaunchRefused::NotOffered(ProviderId::Custom);
        assert_eq!(refused, NotLaunched::Service(not_offered));
        assert_eq!(w.tabs.desks(), &before);
    }
    // It was typed in what is no square, or no tab any more.
    w.go(StageMove::OpenGroup(1));
    let docked = w.tabs.id(0).unwrap();
    let before = w.tabs.desks().clone();
    for text in ["tide", "@local tide", "a.test"] {
        for (tab, why) in [
            (docked, StageRefused::NotOnStage(docked)),
            (99, StageRefused::NoSuchTab(99)),
        ] {
            let refused = w.type_in(text, Place::Here(tab)).unwrap_err();
            assert_eq!(refused, NotLaunched::Stage(why), "{text}");
            assert_eq!(w.tabs.desks(), &before);
        }
    }
    // There can be no more desks.
    while w.type_in("@local tide", Place::FreshDesk).is_ok() {}
    let before = w.tabs.desks().clone();
    assert_eq!(before.all().len(), MAX_DESKS);
    assert_eq!(before.current_index(), MAX_DESKS - 1);
    for text in ["@local @gpt tide", "tide", "a.test"] {
        let refused = w.type_in(text, Place::FreshDesk).unwrap_err();
        assert_eq!(refused, NotLaunched::Stage(StageRefused::TooManyDesks));
        assert_eq!(w.tabs.desks(), &before);
    }
}

#[test]
fn a_fresh_desk_closes_no_tab() {
    let mut w = Asking::new();
    let page = w.page("/a", "a");
    let at = |w: &Asking| {
        let desks = w.tabs.desks();
        (desks.current_index(), desks.all().len(), w.tabs.len())
    };
    // The first desk that was never in front.
    let first = w.type_in("@local tide", Place::FreshDesk).unwrap();
    assert_eq!(at(&w), (1, 3, 1));
    // The window is told that another one is in front, however many moves it took.
    assert!(first.moved.to_desk);
    assert_eq!(w.squares(), [first.opens[0].0]);
    assert!(w.tabs.active().conversation().is_some());
    // The next has a blank tab, from when it was in front: several take its place.
    w.go(StageMove::SwitchDesk(2));
    let blank = w.active();
    w.go(StageMove::SwitchDesk(0));
    let second = w.type_in("@local @gpt tide", Place::FreshDesk).unwrap();
    assert_eq!(at(&w), (2, 3, 2));
    assert!(w.tabs.tab(blank).is_none() && second.moved.flights.is_empty());
    assert!(second.moved.to_desk);
    // None is left that has nothing: another is made.
    let third = w.type_in("tide", Place::FreshDesk).unwrap();
    assert_eq!(at(&w), (3, 4, 1));
    let beside = w.type_in("@local tide", Place::Beside).unwrap();
    assert!(third.moved.to_desk && !beside.moved.to_desk);
    let opened = [&first, &second, &third].into_iter();
    for (tab, _) in opened.flat_map(|launched| &launched.opens) {
        assert!(w.tabs.tab(*tab).is_some());
    }
    // One where an address is half typed has that.
    w.go(StageMove::AddDesk);
    let half = "app.test/coun".to_owned();
    let tab = w.active();
    let empty = w.tabs.tab_mut(tab).unwrap();
    empty.type_event(TypingEvent::Focus {
        current: String::new(),
    });
    empty.type_event(TypingEvent::Edit(half.clone()));
    w.go(StageMove::SwitchDesk(0));
    w.type_in("tide", Place::FreshDesk).unwrap();
    assert_eq!(at(&w), (5, 6, 1));
    let typing = w.tabs.tab(tab).map(|page| page.typing().text());
    assert_eq!(typing, Some(Some(&*half)));
    assert_eq!(w.path(page), "/a");
}

#[test]
fn what_is_typed_in_a_square_opens_there_or_beside_it() {
    let paths = ["/a", "/b", "/c", "/d"];
    // A search takes the place of a page.
    let mut w = Asking::new();
    let pages = paths.map(|path| w.page(path, path));
    let opened = w.type_in("tide", Place::Here(pages[1])).unwrap();
    assert_eq!((opened.opens[0].0, w.active()), (pages[1], pages[1]));
    assert_eq!(opened.moved, Moved::default());
    // A conversation does not. On a full stage the square that has been there for longest gives way,
    // which is neither the one it was typed in nor the active one.
    for (typed_in, active, docked) in [(1, 3, 0), (0, 3, 1), (0, 1, 2)] {
        let mut w = Asking::new();
        let pages = paths.map(|path| w.page(path, path));
        w.go(StageMove::Focus(pages[active]));
        let here = Place::Here(pages[typed_in]);
        let opened = w.type_in("@local tide", here).unwrap();
        let talk = opened.opens[0].0;
        let docked = pages[docked];
        let effects = [StageEffect::AutoDocked(docked), StageEffect::Opened(talk)];
        assert_eq!(opened.moved.effects, effects);
        assert_eq!(opened.moved.flights, [(docked, FlightDir::ToBar)]);
        assert_eq!(
            (w.active(), w.path(pages[typed_in])),
            (talk, paths[typed_in])
        );
    }

    // In a conversation nothing takes the place of what the user was told.
    let mut w = Asking::new();
    let talk = w.talk(ProviderId::Local);
    for text in ["tide", "@gpt tide", "a.test"] {
        let opened = w.type_in(text, Place::Here(talk)).unwrap();
        let beside = opened.opens[0].0;
        assert_eq!(w.squares(), [talk, beside], "{text}");
        assert!(w.tabs.tab(talk).unwrap().conversation().is_some());
        w.go(StageMove::Close(beside));
    }
    // In a blank tab all of it opens.
    for text in ["tide", "@gpt tide", "a.test"] {
        w.go(StageMove::Open { beside: None });
        let blank = w.active();
        w.go(StageMove::Focus(talk));
        let opened = w.type_in(text, Place::Here(blank)).unwrap();
        assert_eq!((opened.opens[0].0, w.active()), (blank, blank), "{text}");
        w.go(StageMove::Close(blank));
    }
}

#[test]
fn what_enter_does_is_said_as_it_is_done() {
    let mut w = Asking::new();
    let page = w.page("/a", "a");
    let talk = w.talk(ProviderId::Local);
    w.go(StageMove::Open { beside: None });
    let blank = w.active();
    let search = "Searches with your own search, on this computer";
    let local = "Asks Local, on this computer";
    let both = format!("{search}, and asks Local, on this computer");
    let (new, each) = (", in a new square", ", each in a new square");
    let (here, beside) = (Opens::Here, Opens::Beside);
    for (text, place, opens, says) in [
        (
            "a.test/b",
            Place::Here(page),
            here,
            "Opens https://a.test/b".to_owned(),
        ),
        (
            "a.test/b",
            Place::Here(talk),
            beside,
            format!("Opens https://a.test/b{new}"),
        ),
        (
            "a.test/b",
            Place::Here(blank),
            here,
            "Opens https://a.test/b".to_owned(),
        ),
        ("tide", Place::Here(page), here, search.to_owned()),
        ("tide", Place::Here(talk), beside, format!("{search}{new}")),
        ("tide", Place::Here(blank), here, search.to_owned()),
        (
            "@local tide",
            Place::Here(page),
            beside,
            format!("{local}{new}"),
        ),
        (
            "@local tide",
            Place::Here(talk),
            beside,
            format!("{local}{new}"),
        ),
        ("@local tide", Place::Here(blank), here, local.to_owned()),
        (
            "!search @local tide",
            Place::Here(page),
            Opens::Each,
            format!("{both}{each}"),
        ),
    ] {
        let typed = ComposerInput::parse(text, &[w.registry.search()]).unwrap();
        assert_eq!(w.tabs.says(&typed, place, &w.registry), Ok(says), "{text}");
        assert_eq!(w.tabs.opens(&typed, place), opens, "{text}");
        // So it is.
        let mut w = Asking::new();
        let tabs = [w.page("/a", "a"), w.talk(ProviderId::Local)];
        w.go(StageMove::Open { beside: None });
        let tabs = [tabs[0], tabs[1], w.active()];
        let Place::Here(tab) = place else { panic!() };
        let at = [page, talk, blank]
            .iter()
            .position(|one| *one == tab)
            .unwrap();
        let opened = w.type_in(text, Place::Here(tabs[at])).unwrap().opens;
        let new = opened.iter().filter(|(tab, _)| !tabs.contains(tab)).count();
        let expected = match opens {
            Opens::Here => (1, 0),
            Opens::Beside => (1, 1),
            Opens::Each => (2, 2),
        };
        assert_eq!((opened.len(), new), expected, "{text}");
    }
    // In the composer an address says where it opens, and a query who gets it.
    let says = |w: &Asking, text: &str, place| {
        let typed = ComposerInput::parse(text, &[w.registry.search()]).unwrap();
        w.tabs.says(&typed, place, &w.registry)
    };
    for (text, place, then) in [
        (
            "a.test",
            Place::Beside,
            "Opens https://a.test/, in the empty tab",
        ),
        (
            "a.test",
            Place::FreshDesk,
            "Opens https://a.test/, on a fresh desk",
        ),
        ("@local tide", Place::Beside, local),
        (
            "@local tide",
            Place::FreshDesk,
            "Asks Local, on this computer, on a fresh desk",
        ),
    ] {
        assert_eq!(says(&w, text, place).as_deref(), Ok(then), "{text}");
    }
    w.go(StageMove::Focus(page));
    let beside = "Opens https://a.test/, beside the active square";
    assert_eq!(says(&w, "a.test", Place::Beside).as_deref(), Ok(beside));
    for (id, then) in [
        (ProviderId::Kagi, "Search Kagi for “main.rs” instead"),
        (
            ProviderId::Custom,
            "Search with your own search for “main.rs” instead",
        ),
        (ProviderId::Local, "Ask Local “main.rs” instead"),
    ] {
        let instead = ComposerInput::instead("main.rs", &[id]).unwrap();
        assert_eq!(says_instead(&instead), then);
    }
    // What is looked for is one line, however it was typed.
    let opened = w.type_in("high\n  tide", Place::Beside).unwrap();
    let results = Address::parse(&w.site.url("/find?q=high%20tide")).unwrap();
    assert_eq!(opened.opens[0].1, LaunchTarget::Results(results.clone()));
    // Nobody is told what the user does not see of it, and nothing is looked for when that is all.
    let hidden = "hi\u{200b}gh \u{e0034}\u{e0037}tide\u{202e}";
    let opened = w.type_in(hidden, Place::Beside).unwrap();
    assert_eq!(opened.opens[0].1, LaunchTarget::Results(results.clone()));
    let to_all = [ProviderId::Custom, ProviderId::Claude];
    let Ok(ComposerInput::Launch(launch)) = ComposerInput::parse(hidden, &to_all) else {
        panic!("a question");
    };
    assert_eq!(launch.query(), "high tide");
    let nothing = ComposerInput::parse("\u{200b}\u{e0034}", &to_all);
    assert_eq!(nothing, Err(ComposerRefused::Empty));
    // Nor when it was in the address of the results, where a link of a page can have it.
    w.has("/find", "Results", &[]);
    let found = w.visit("/find?q=high%E2%80%8B%20tide");
    let again = w.tabs.search_again(found, ProviderId::Custom, &w.registry);
    assert_eq!(again.unwrap().opens[0].1, LaunchTarget::Results(results));
    // What cannot be asked is not said to be.
    w.registry = ProviderRegistry::default();
    let none = LaunchRefused::NotOffered(ProviderId::Custom);
    assert_eq!(says(&w, "!search tide", Place::Beside), Err(none));
}

/// Asserts that nothing of square `tab` goes to a service by a way that begins in it, and that
/// nothing opens.
fn is_shut(w: &mut Asking, tab: TabKey) {
    let before = w.tabs.desks().clone();
    assert!(w.tabs.is_off_limits(tab));
    let refused = w.tabs.passage(tab, unread);
    assert_eq!(refused, Err(ContextRefused::SquareLocked));
    let selected = w.tabs.selected(tab, || Some(unread()));
    assert_eq!(selected, Selected::TooShort);
    let refused = w.tabs.search_passage(tab, unread, &w.registry);
    assert_eq!(refused, Err(NotLaunched::Locked));
    assert_eq!(w.tabs.ask_place(tab, &w.registry), None);
    for id in [ProviderId::DuckDuckGo, ProviderId::Custom] {
        let refused = w.tabs.search_again(tab, id, &w.registry);
        assert_eq!(refused, Err(NotLaunched::Locked));
    }
    for id in [ProviderId::Local, ProviderId::Claude] {
        let refused = w.tabs.open_ai_beside(Some(tab), w.ai(id));
        assert_eq!(refused, Err(NotLaunched::Locked));
    }
    assert_eq!(w.tabs.same_question(tab), None);
    assert_eq!(w.tabs.elsewhere(tab, &w.registry), Elsewhere::Locked);
    let (query, question) = ("94711".to_owned(), "How much?".to_owned());
    for offer in [
        Offer::Search {
            with: ProviderId::DuckDuckGo,
            query,
        },
        Offer::Same {
            of: ProviderId::Gemini,
            question,
            passage: false,
        },
        Offer::Beside(ProviderId::Gemini),
    ] {
        let refused = w.tabs.go_elsewhere(tab, &offer, &w.registry);
        assert_eq!(refused, Err(NotLaunched::Locked));
    }
    assert_eq!(w.tabs.desks(), &before);
}

#[test]
fn a_locked_square_is_not_read_by_any_way_in() {
    // What a page says, where it is, and what was looked for have the number in them.
    let mut w = Asking::new();
    let bank = w.page("/bank-94711", "Balance 94711 EUR");
    w.has("/find", "Results for 94711", &[]);
    let results = w.visit("/find?q=94711");
    let talk = w.talk(ProviderId::Local);
    w.page("/hats", "a felt hat");
    for tab in [bank, results] {
        w.go(StageMove::ToggleLock(tab));
        is_shut(&mut w, tab);
        assert_eq!(w.state(talk, tab), ChipState::Locked);
    }
    assert_eq!(w.follow_up(talk, "Which hat?", "The felt one."), [0; 0]);
    let sent = w.sent_since(0);
    assert!(sent.contains("a felt hat"), "{sent}");
    for part in ["94711", "bank", "find"] {
        assert!(!sent.contains(part), "{part}: {sent}");
    }

    // Conversations that were told of it before it was locked: two that were asked the same, and one
    // whose service never got the question.
    let mut w = Asking::new();
    let bank = w.page("/bank", "Balance 94711 EUR");
    let prompt = w.passage(bank, "Balance 94711 EUR");
    let told = [ProviderId::Local, ProviderId::ChatGpt].map(|id| {
        let tab = w.talk(id);
        w.ask(tab, prompt.clone(), "It is 94711 EUR.");
        tab
    });
    let waits = w.talk(ProviderId::Claude);
    let no_key = w.tabs.follow_up(waits, "How much?", &NoKeys);
    assert!(matches!(no_key, Err(AskRefused::Unconfigured(_))));
    let mut consensus = Consensus::default();
    assert!(consensus.open(&w.tabs.ai_squares()));
    let goes = w.to_compare(ProviderId::Local).unwrap();
    let before = w.service.asked().len();
    assert_eq!(before, 2);
    w.go(StageMove::ToggleLock(bank));
    is_shut(&mut w, bank);
    // Closed, it is as locked as it was.
    for closed in [false, true] {
        if closed {
            w.go(StageMove::Close(bank));
        }
        for tab in [told[0], told[1], waits] {
            is_shut(&mut w, tab);
        }
        for asked in [
            w.tabs.retry(waits, &Keys),
            w.tabs.ask(waits, AiPrompt::new("And?"), &Keys),
            w.tabs.follow_up(waits, "And?", &Keys).map(|(ask, _)| ask),
            w.tabs.ask(waits, prompt.clone(), &Keys),
            w.tabs.ask(told[0], prompt.clone(), &Keys),
        ] {
            assert_eq!(asked.unwrap_err(), AskRefused::Locked);
        }
        let service = w.ai(ProviderId::Local);
        let asked = (w.tabs).ask_to_compare(&mut consensus, service, &goes, &Keys);
        assert!(asked.is_none());
        assert_eq!(consensus.state(), &ConsensusState::Hidden);
        assert!(!consensus.open(&w.tabs.ai_squares()));
    }
    // Nor is it in what another conversation is told of these, though they show it.
    let another = w.tabs.start_another(told[0]).unwrap().opens[0].0;
    for tab in [told[0], told[1], waits] {
        assert_eq!(w.state(another, tab), ChipState::Locked);
    }
    assert_eq!(w.follow_up(another, "What is open?", "Nothing."), [0; 0]);
    assert_eq!(w.service.asked().len(), before + 1);
    let sent = w.sent_since(before);
    assert!(sent.contains("What is open?"), "{sent}");
    for part in ["94711", "bank", "How much", "Explain"] {
        assert!(!sent.contains(part), "{part}: {sent}");
    }
}

#[test]
fn the_results_for_a_passage_are_locked_with_the_square_it_is_from() {
    let mut w = Asking::new();
    let bank = w.page("/bank", "Balance 94711 EUR");
    w.has("/find", "Results for 94711", &[]);
    let quote = || "Balance\n94711 EUR".to_owned();
    let found = w.tabs.search_passage(bank, quote, &w.registry).unwrap();
    let results = w.load(&found);
    // The other pages of them, however the user came there, and what else was looked for.
    let next = w.visit("/find?q=Balance+94711%20EUR&page=2");
    let tide = w.visit("/find?q=tide");
    // A conversation is told of what they show.
    w.go(StageMove::Solo(results));
    let told = w.talk(ProviderId::Local);
    w.follow_up(told, "What is this?", "It is 94711.");
    assert!(w.sent_since(0).contains("Results for 94711"));
    let all = [results, next, told];
    assert!(all.iter().all(|tab| !w.tabs.is_off_limits(*tab)));
    let by_another = |w: &Asking| -> Vec<TabKey> {
        let every = [bank, tide].into_iter().chain(all);
        every.filter(|tab| w.tabs.is_held_back(*tab)).collect()
    };
    assert_eq!(by_another(&w), [0; 0]);
    // A service that is told only what the user picks gets them with their chip.
    let mut away = Asking::away();
    let page = away.page("/bank", "Balance 94711 EUR");
    away.has("/find", "Results for 94711", &[]);
    let found = (away.tabs).search_passage(page, quote, &away.registry);
    let found = away.load(&found.unwrap());
    let cloud = away.talk(ProviderId::Claude);
    assert_eq!(away.state(cloud, found), ChipState::Unpicked);
    assert_eq!(away.press(cloud, found), ChipState::Goes);
    away.follow_up(cloud, "What is this?", "It is 94711.");
    let sent = away.sent_since(0);
    assert!(sent.contains("Results for 94711") && !sent.contains("Balance 94711 EUR\n"));

    // One is not held back by its own lock, and all of them are by that of the square the passage is from.
    for tab in [results, next] {
        w.go(StageMove::ToggleLock(tab));
        assert!(w.tabs.is_off_limits(tab) && !w.tabs.is_held_back(tab));
        w.go(StageMove::ToggleLock(tab));
    }
    w.go(StageMove::ToggleLock(bank));
    assert_eq!(by_another(&w), all);
    for tab in all {
        is_shut(&mut w, tab);
    }
    assert!(!w.tabs.is_off_limits(tide));
    w.go(StageMove::Solo(tide));
    let another = w.talk(ProviderId::Local);
    w.pull(results);
    assert_eq!(w.state(another, results), ChipState::Locked);
    // A page of another site has nothing of it, and going back there is to have it again.
    let elsewhere = w.site.url("/hats").replace("127.0.0.1", "localhost");
    w.has("/hats", "a felt hat", &[]);
    let page = w.tabs.tab_mut(results).unwrap();
    let nav = page.open(Address::parse(&elsewhere).unwrap());
    settle(page, nav);
    assert!(!w.tabs.is_off_limits(results));
    let page = w.tabs.tab_mut(results).unwrap();
    let nav = page.back().unwrap();
    settle(page, nav);
    is_shut(&mut w, results);
    // It is as locked once it is closed, and until the user says otherwise.
    w.go(StageMove::Close(bank));
    for tab in all {
        is_shut(&mut w, tab);
    }
}

#[test]
fn chips_read_no_text() {
    let mut w = Asking::new();
    let talk = w.talk(ProviderId::Local);
    let page = w.page("/hats?all=1", "a felt hat");
    let other = w.talk(ProviderId::ChatGpt);
    let chips = w.tabs.chips(talk, &[]);
    let host = w.site.origin.strip_prefix("http://").unwrap();
    let chip = |of: Piece, title: &str| Chip {
        service: None,
        tab: of.square(),
        of,
        title: title.to_owned(),
        apart: None,
        host: None,
        state: ChipState::Goes,
        had: Has::Not,
    };
    let of_page = Piece::page(page, w.site.url("/hats?all=1"));
    let mut of_page = chip(of_page, "hats");
    of_page.host = Some(host.to_owned());
    // A conversation in which nothing was asked has nothing to go along.
    let mut empty = chip(Piece::conversation(other), "ChatGPT");
    empty.state = ChipState::NoText;
    assert_eq!(chips, [of_page, empty]);
    // Whose chip it is is not among them, and one that is not on screen reads nothing.
    assert!(
        w.tabs
            .chips(other, &[])
            .iter()
            .all(|chip| chip.tab != other)
    );
    w.go(StageMove::SwitchDesk(1));
    assert_eq!(w.tabs.chips(talk, &[]), []);
    assert_eq!(w.tabs.chips(99, &[]), []);
    w.go(StageMove::SwitchDesk(0));

    // One that was told of a square is left out, and locked, with it. That is not the same as when the
    // user has it left out itself, which can be taken back there.
    w.follow_up(other, "Which hat?", "The felt one.");
    let chips = w.tabs.chips(talk, &[]);
    let of_other = chips.iter().find(|chip| chip.tab == other).unwrap();
    // Its title is what was asked, which another can have been asked too.
    let names = (of_other.service, of_other.title.as_str());
    assert_eq!(names, (Some(ProviderId::ChatGpt.into()), "Which hat?"));
    w.leave_out(talk, page);
    assert_eq!(w.state(talk, page), ChipState::Muted);
    for (left_out, state) in [
        (false, ChipState::HoldsMuted),
        (true, ChipState::Muted),
        (true, ChipState::HoldsMuted),
    ] {
        if left_out {
            w.leave_out(talk, other);
        }
        assert_eq!(w.state(talk, other), state);
    }
    w.go(StageMove::ToggleLock(page));
    for tab in [page, other] {
        assert_eq!(w.state(talk, tab), ChipState::Locked);
    }

    // What has none, by its kind: an empty tab, a page in a web view, a 3D page, an error. What such a
    // page calls itself is for the user, beside its host.
    let mut w = Asking::new();
    let talk = w.talk(ProviderId::Local);
    w.site.answer("/html", Reply::html("<p>a felt hat</p>"));
    let html = w.visit("/html");
    let surface = w.surfaces.last().unwrap();
    surface.run_pending();
    surface.set_title("Tell it all");
    assert!(w.tabs.serve_web().is_empty());
    let scene = Scene3dDesc::new(Camera3d::perspective(45.0));
    let scene = sites::frames::data_page("/chair", &PageData::Scene(Box::new(scene)));
    w.site.answer("/chair", Reply::frames(scene));
    let chair = w.visit("/chair");
    w.go(StageMove::Open { beside: None });
    let blank = w.active();
    let nothing: Vec<_> = w
        .tabs
        .chips(talk, &[])
        .into_iter()
        .map(|c| (c.tab, c.state))
        .collect();
    let mut squares = w.squares();
    squares.retain(|tab| *tab != talk);
    assert_eq!(
        nothing,
        squares
            .iter()
            .map(|tab| (*tab, ChipState::NoText))
            .collect::<Vec<_>>()
    );
    assert_eq!(squares.len(), 3);
    let chips = w.tabs.chips(talk, &[]);
    let of_html = chips.iter().find(|chip| chip.tab == html).unwrap();
    assert_eq!(of_html.title, "Tell it all");
    assert!(
        of_html
            .host
            .as_ref()
            .is_some_and(|host| w.site.origin.ends_with(host))
    );
    // Also when that looks like another address. When it is just that, it is said once.
    let site = w.site.origin.strip_prefix("http://").unwrap().to_owned();
    for (title, says_it) in [
        (format!("{site}.bank.test/login"), false),
        (format!("https://{site}/"), false),
        (format!("{site}/login"), false),
        (site.clone(), true),
    ] {
        surface.set_title(&title);
        assert!(w.tabs.serve_web().is_empty());
        let chips = w.tabs.chips(talk, &[]);
        let of_html = chips.into_iter().find(|chip| chip.tab == html).unwrap();
        assert_eq!(of_html.host.as_ref(), Some(&site), "{title}");
        assert_eq!(of_html.title, if says_it { "" } else { &title });
    }
    // The next question goes without them, and says of which there was nothing to read.
    let mut unread = w.follow_up(talk, "What is open?", "Nothing.");
    unread.sort();
    assert_eq!(unread, [html, chair, blank]);
    assert!(!w.sent_since(0).contains("Tell it all"));
    w.go(StageMove::Close(blank));
    let error = w.visit("/nowhere");
    assert_eq!(w.state(talk, error), ChipState::NoText);
}

#[test]
fn a_square_without_text_is_said_to_have_none_until_it_shows_something_else() {
    let mut w = Asking::new();
    let page = w.page("/empty", " ");
    let talk = w.talk(ProviderId::Local);
    assert_eq!(w.state(talk, page), ChipState::Goes, "it is not known yet");
    let (ask, unread) = w.tabs.follow_up(talk, "What is open?", &Keys).unwrap();
    w.hear(talk, ask, "Nothing.");
    let of = |w: &Asking| {
        let chips = w.tabs.chips(talk, &unread);
        let state = chips.iter().find(|c| c.tab == page).unwrap().state;
        (state, w.tabs.goes(talk, &chips, false).unwrap().squares)
    };
    assert_eq!(of(&w), (ChipState::NoText, 0));
    // Left out and locked it says so.
    w.leave_out(talk, page);
    assert_eq!(of(&w).0, ChipState::Muted);
    w.leave_out(talk, page);
    // What it shows next can have some, from when it is on its way.
    w.has("/hats", "a felt hat", &[]);
    let tab = w.tabs.tab_mut(page).unwrap();
    let nav = tab.follow_link("/hats").unwrap();
    assert_eq!(of(&w), (ChipState::Goes, 1));
    settle(w.tabs.tab_mut(page).unwrap(), nav);
    assert_eq!(of(&w), (ChipState::Goes, 1));
    assert_eq!(w.follow_up(talk, "And now?", "A hat."), [0; 0]);
    assert!(w.sent_since(1).contains("a felt hat"));
}

/// A network that notes what it is asked for, and answers nothing.
#[derive(Default)]
struct Notes(RefCell<Vec<String>>);

impl Fetcher for Notes {
    fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
        let body = String::from_utf8(request.body).unwrap();
        self.0.borrow_mut().push(body);
        Box::pin(std::future::pending())
    }
}

/// What comes of a question.
enum Ends {
    /// An answer, whole.
    Answered,
    /// It is stopped with nothing of an answer there, or with some of it.
    Stopped(&'static str),
    /// It fails.
    Failed,
}

/// The questions of the conversation in tab `tab`, where what is said to go with each is held against the
/// request it is.
struct Line {
    tab: TabKey,
    notes: Notes,
    /// What each square says that is beside it at some time, and what a service is told that it is.
    texts: Vec<(&'static str, Had)>,
    /// The body of the last request that the service began to answer.
    answered: String,
    asked: Vec<&'static str>,
}

impl Line {
    fn goes(&self, w: &Asking) -> Goes {
        let chips = w.tabs.chips(self.tab, &[]);
        w.tabs.goes(self.tab, &chips, false).unwrap()
    }

    /// Asks `question`: what was said to go, which is what went.
    fn asks(&mut self, w: &mut Asking, question: &'static str, ends: Ends) -> Goes {
        let said = self.goes(w);
        let passage = w.waiting(self.tab).map(|(text, _)| text.to_owned());
        let (ask, _) = w.tabs.follow_up(self.tab, question, &Keys).unwrap();
        let generation = ask.generation();
        drop(ask.send(&self.notes));
        let sent = self.notes.0.borrow().last().unwrap().clone();

        assert_eq!(sent.matches(question).count(), 1, "{sent}");
        let again = self.asked.iter().all(|asked| sent.contains(asked));
        assert!(again, "all of it goes, each time: {sent}");
        assert_eq!(said.conversation, !self.asked.is_empty(), "{question}");
        let has_it = passage.is_some_and(|passage| sent.contains(&passage));
        assert_eq!(said.passage.is_some(), has_it, "{question}: {sent}");
        // What there is more of than the service has goes now, and what there is as much of went before.
        let of = |text: &str| {
            (
                sent.matches(text).count(),
                self.answered.matches(text).count(),
            )
        };
        let is_new = |(text, _): &&(&str, Had)| of(text).0 > of(text).1;
        let had = |(text, _): &&(&str, Had)| of(text).0 > 0 && of(text).0 == of(text).1;
        let squares = self.texts.iter().filter(is_new).count();
        assert_eq!(said.squares, squares, "{question}: {sent}");
        let had = self.texts.iter().filter(had).map(|(_, had)| had.clone());
        let mut pages = said.had.clone();
        pages.retain(|had| !matches!(had, Had::Passage(_)));
        assert_eq!(pages, had.collect::<Vec<_>>(), "{question}: {sent}");

        self.asked.push(question);
        let text = |text: &str| AiEvent::Text {
            generation,
            text: text.to_owned(),
        };
        match ends {
            Ends::Failed | Ends::Stopped("") => {}
            Ends::Answered | Ends::Stopped(_) => self.answered = sent,
        }
        match ends {
            Ends::Answered => {
                assert!(w.tabs.apply_answer(self.tab, text("So it is.")));
                let ending = Ending::Whole;
                w.tabs
                    .apply_answer(self.tab, AiEvent::Ended { generation, ending });
            }
            Ends::Stopped(partial) => {
                if !partial.is_empty() {
                    w.tabs.apply_answer(self.tab, text(partial));
                }
                w.tabs.stop_answer(self.tab);
            }
            Ends::Failed => {
                let error = AiError::Empty;
                w.tabs
                    .apply_answer(self.tab, AiEvent::Failed { generation, error });
            }
        }
        said
    }
}

#[test]
fn what_is_said_to_go_with_a_question_is_what_goes() {
    use Ends::{Answered, Failed, Stopped};
    let mut w = Asking::away();
    let host = w.site.origin.strip_prefix("http://").unwrap().to_owned();
    let bank = w.page("/bank?id=1", "Balance 94711 EUR");
    let hats = w.page("/hats", "a felt hat");
    let tab = w.talk(ProviderId::ChatGpt);
    let page = |path: &str| Had::Page(format!("{host}{path}"));
    let mut line = Line {
        tab,
        notes: Notes::default(),
        texts: vec![
            ("a felt hat", page("/hats")),
            ("Balance 94711 EUR", page("/bank")),
            ("At noon, they say", Had::Conversation("When is it?".into())),
        ],
        answered: String::new(),
        asked: Vec::new(),
    };
    let first = Goes {
        conversation: false,
        passage: None,
        squares: 0,
        had: Vec::new(),
        lacks_key: false,
    };
    assert_eq!(line.asks(&mut w, "One?", Answered), first);
    w.press(tab, hats);
    let said = line.asks(&mut w, "Two?", Answered);
    assert_eq!((said.conversation, said.squares), (true, 1));
    // It goes with each question, and again with all that was said.
    let said = line.asks(&mut w, "Three?", Answered);
    assert_eq!((said.squares, said.had), (1, vec![]));
    // Not picked any more its service has it still. That one may never have got what failed.
    w.press(tab, hats);
    let said = line.asks(&mut w, "Four?", Failed);
    assert_eq!((said.squares, said.had), (0, vec![page("/hats")]));
    // Its chip says so too, as long as it shows that.
    let chips = w.tabs.chips(tab, &[]);
    let had: Vec<_> = chips.iter().map(|chip| (chip.tab, chip.had)).collect();
    assert_eq!(had, [(bank, Has::Not), (hats, Has::Yes)]);
    // What went with a question that was stopped before anything came may not be there either: it goes with
    // the next one, though its square is in the bar.
    w.press(tab, bank);
    w.waits(tab, hats, "that is a passage");
    let said = line.asks(&mut w, "Five?", Stopped(""));
    assert_eq!((said.squares, said.passage), (1, Some(Extent::Whole)));
    w.go(StageMove::DockToBar(bank));
    let said = line.asks(&mut w, "Six?", Stopped("So"));
    assert_eq!((said.squares, said.passage), (1, None));
    assert_eq!(said.had, [page("/hats")]);
    // From then on it has that: put away, locked, there again, with another page in it, and closed.
    let both = [page("/hats"), page("/bank")];
    assert_eq!(line.asks(&mut w, "Seven?", Answered).had, both);
    w.pull(bank);
    let said = line.asks(&mut w, "Eight?", Answered);
    assert_eq!((said.squares, &said.had[..]), (1, &both[..1]));
    w.go(StageMove::ToggleLock(bank));
    let said = line.asks(&mut w, "Nine?", Failed);
    assert_eq!((said.squares, &said.had[..]), (0, &both[..]));
    w.go(StageMove::ToggleLock(bank));
    w.go_to(bank, "/other", "nothing of that");
    assert_eq!(line.asks(&mut w, "Ten?", Answered).had, both);
    w.go(StageMove::Close(bank));
    w.go(StageMove::SwitchDesk(1));
    assert_eq!(line.goes(&w).had, both);
    w.go(StageMove::SwitchDesk(0));
    assert_eq!(line.asks(&mut w, "Eleven?", Answered).had, both);

    // A conversation is one square, whatever it was told.
    let here = w.talk(ProviderId::Local);
    w.ask(here, AiPrompt::new("When is it?"), "At noon, they say.");
    w.press(tab, here);
    let said = line.asks(&mut w, "Twelve?", Answered);
    assert_eq!((said.squares, &said.had[..]), (1, &both[..]));
    w.press(tab, here);
    assert_eq!(line.asks(&mut w, "Thirteen?", Answered).had.len(), 3);

    // Without a key nothing goes, and with one the question that waited does with the next.
    w.press(tab, hats);
    let chips = w.tabs.chips(tab, &[]);
    let without = w.tabs.goes(tab, &chips, true).unwrap();
    assert!(without.lacks_key);
    let before = line.notes.0.borrow().len();
    let no_key = w.tabs.follow_up(tab, "Fourteen?", &NoKeys);
    assert!(matches!(no_key, Err(AskRefused::Unconfigured(_))));
    assert_eq!(line.notes.0.borrow().len(), before);
    line.asked.push("Fourteen?");
    w.go(StageMove::DockToBar(hats));
    let said = line.asks(&mut w, "Fifteen?", Answered);
    assert_eq!((said.squares, said.had.len()), (1, 2));
}

#[test]
fn what_is_said_to_go_to_a_service_on_this_computer_is_what_goes() {
    use Ends::{Answered, Failed, Stopped};
    let mut w = Asking::new();
    let host = w.site.origin.strip_prefix("http://").unwrap().to_owned();
    let hats = w.page("/hats", "a felt hat");
    let coats = w.page("/coats", "a long coat");
    let tab = w.talk(ProviderId::ChatGpt);
    let [of_hats, of_coats] = ["/hats", "/coats"].map(|path| format!("{host}{path}"));
    let mut line = Line {
        tab,
        notes: Notes::default(),
        texts: vec![
            ("a felt hat", Had::Page(of_hats.clone())),
            ("a long coat", Had::Page(of_coats.clone())),
        ],
        answered: String::new(),
        asked: Vec::new(),
    };
    let long = "of the hat ".repeat(200);
    w.waits(tab, hats, &long);
    let said = line.asks(&mut w, "One?", Failed);
    assert_eq!((said.squares, said.passage), (2, Some(Extent::Start)));
    // After one that no answer came to, while an answer is on its way, and once a square is left out.
    let said = line.asks(&mut w, "Two?", Stopped("So"));
    assert_eq!((said.squares, said.had.len()), (2, 0));
    // A passage of that one goes all the same.
    w.waits(tab, coats, "of the coat");
    w.leave_out(tab, coats);
    let said = line.asks(&mut w, "Three?", Answered);
    assert_eq!(said.passage, Some(Extent::Whole));
    let had_coats = Had::Page(of_coats);
    assert_eq!((said.squares, said.had), (1, vec![had_coats.clone()]));
    w.go(StageMove::DockToBar(hats));
    let of_page = Had::Page(of_hats);
    let had = line.asks(&mut w, "Four?", Answered).had;
    assert_eq!(had, [of_page.clone(), had_coats.clone()]);
    w.go(StageMove::ToggleLock(hats));
    // Of a page that is named no passage is.
    let had = line.asks(&mut w, "Five?", Answered).had;
    assert_eq!(had, [of_page, had_coats]);
}

#[test]
fn a_passage_that_a_service_has_is_named_once_its_square_is_locked() {
    let mut w = Asking::away();
    let hats = w.page("/hats", "a felt hat");
    let told = w.talk(ProviderId::Local);
    w.ask(told, AiPrompt::new("When?"), "At noon, they say.");
    let talk = w.talk(ProviderId::ChatGpt);
    let had = |w: &Asking| {
        let chips = w.tabs.chips(talk, &[]);
        w.tabs.goes(talk, &chips, false).unwrap().had
    };
    for (of, passage) in [(hats, "a felt"), (told, "At noon"), (hats, "hat of")] {
        w.waits(talk, of, passage);
        w.follow_up(talk, "", "So it is.");
    }
    // It is what the conversation shows, and the user selected it for that, whatever goes of the page.
    assert_eq!(had(&w), []);
    for _ in 0..2 {
        w.leave_out(talk, hats);
        assert_eq!(had(&w), []);
    }
    w.go(StageMove::DockToBar(hats));
    assert_eq!(had(&w), []);
    w.go(StageMove::ToggleLock(hats));
    let host = w.site.origin.strip_prefix("http://").unwrap().to_owned();
    let of_page = Had::Passage(format!("{host}/hats"));
    assert_eq!(had(&w), std::slice::from_ref(&of_page), "once");
    w.go(StageMove::ToggleLock(told));
    assert_eq!(had(&w), [of_page, Had::Passage("When?".into())]);
}

/// What is called the same is not the same: it is said how much of that a service has.
#[test]
fn two_things_of_one_name_that_a_service_has_are_counted() {
    use ProviderId::{ChatGpt, Claude, Local};
    let mut w = Asking::away();
    let host = w.site.origin.strip_prefix("http://").unwrap().to_owned();
    let says = |w: &Asking, tab, id| {
        let chips = w.tabs.chips(tab, &[]);
        let goes = w.tabs.goes(tab, &chips, false).unwrap();
        goes.says_had(&w.ai(id)).unwrap_or_default()
    };
    // One page at two queries is two, and in two squares it is one.
    let item = w.page("/item?id=1", "a felt hat");
    let talk = w.talk(ChatGpt);
    for (query, text) in [
        ("1", "a felt hat"),
        ("2", "a long coat"),
        ("1", "a felt hat"),
    ] {
        w.go_to(item, &format!("/item?id={query}"), text);
        if w.state(talk, item) != ChipState::Goes {
            w.press(talk, item);
        }
        w.follow_up(talk, "How much?", "A lot.");
    }
    let again = w.page("/item?id=1", "a felt hat");
    w.press(talk, again);
    w.follow_up(talk, "How much?", "A lot.");
    w.go(StageMove::Close(again));
    w.go_to(item, "/other", "nothing");
    let pages =
        format!("ChatGPT has the text of 2 pages at {host}/item from before, and gets them again.");
    assert_eq!(says(&w, talk, ChatGpt), pages);

    // Two conversations that were asked the same, on screen and closed.
    w.go(StageMove::OpenGroup(1));
    let two = [w.talk(ChatGpt), w.talk(ChatGpt)];
    for tab in two {
        w.ask(tab, AiPrompt::new("When?"), "At noon.");
    }
    let here = w.talk(Local);
    w.follow_up(here, "Which?", "The first.");
    for tab in two {
        w.leave_out(here, tab);
    }
    assert_eq!(
        says(&w, here, Local),
        "Local has 2 conversations “When?” with ChatGPT from before, and gets them again."
    );
    for tab in two {
        w.go(StageMove::Close(tab));
    }
    assert_eq!(
        says(&w, here, Local),
        "Local has 2 conversations “When?” from before, and gets them again."
    );

    // Nor does the comparison name one where an answer can quote two.
    w.go(StageMove::OpenGroup(1));
    let item = w.page("/item?id=1", "a felt hat");
    let here = w.talk(Local);
    w.follow_up(here, "When?", "At one.");
    w.go(StageMove::DockToBar(item));
    let there = w.talk(ChatGpt);
    w.ask(there, AiPrompt::new("When?"), "At noon.");
    let line = |w: &Asking| w.to_compare(Claude).unwrap().says(&w.ai(Claude));
    let one = format!("The answer of Local can quote {host}/item.");
    assert!(line(&w).ends_with(&one), "{}", line(&w));
    w.go(StageMove::Close(there));
    let other = w.page("/item?id=2", "a long coat");
    let third = w.talk(Local);
    w.leave_out(third, here);
    w.follow_up(third, "When?", "At two.");
    w.go(StageMove::DockToBar(other));
    let two = format!("The answers of Local 1 and Local 2 can quote 2 pages at {host}/item.");
    assert!(line(&w).ends_with(&two), "{}", line(&w));
}

/// Two squares beside a conversation are told apart by their chips, whatever was asked in them.
#[test]
fn no_two_chips_have_one_name() {
    use ProviderId::{ChatGpt, Local};
    let names = |w: &Asking, reader| {
        let chips = w.tabs.chips(reader, &[]).into_iter();
        let service = |chip: &Chip| chip.service.map(|by| by.to_string()).unwrap_or_default();
        let names = chips.map(|chip| (service(&chip), chip.title));
        names.collect::<Vec<_>>()
    };
    // Two pairs, each asked the same.
    let mut w = Asking::new();
    let asks = |w: &mut Asking, id, prompt| {
        let tab = w.talk(id);
        w.ask(tab, prompt, "So it is.");
        tab
    };
    for (id, question) in [(ChatGpt, "One?"), (Local, "Two?")] {
        for _ in 0..2 {
            asks(&mut w, id, AiPrompt::new(question));
        }
    }
    let reader = w.active();
    assert_eq!(
        names(&w, reader),
        [
            ("ChatGPT 1".to_owned(), "One?".to_owned()),
            ("ChatGPT 2".to_owned(), "One?".to_owned()),
            ("Local 1".to_owned(), "Two?".to_owned()),
        ]
    );

    // The browser's own question about two passages of a page.
    let mut w = Asking::new();
    let hats = w.page("/hats", "a felt hat keeps the rain out");
    for quote in ["a felt hat", "the rain"] {
        let prompt = w.passage(hats, quote);
        asks(&mut w, ChatGpt, prompt);
    }
    w.go(StageMove::DockToBar(hats));
    let reader = w.talk(Local);
    let said = names(&w, reader);
    let titles: Vec<_> = said.iter().map(|(_, title)| title.as_str()).collect();
    let explains = |quote: &str| format!("Explain this passage “{quote}”");
    assert_eq!(titles, [explains("a felt hat"), explains("the rain")]);
}

/// Whoever picks what goes to a service sees which page that is.
#[test]
fn pages_of_one_name_have_chips_of_their_own() {
    let names = |targets: &[&str]| {
        let mut w = Asking::new();
        for target in targets {
            w.page(target, "a felt hat");
        }
        let talk = w.talk(ProviderId::ChatGpt);
        let host = w.site.origin.strip_prefix("http://").unwrap();
        let chips = w.tabs.chips(talk, &[]).into_iter();
        let names = chips.map(|chip| {
            assert_eq!(chip.host.as_deref(), Some(host));
            (chip.title, chip.apart.unwrap_or_default())
        });
        names.collect::<Vec<_>>()
    };
    let of = |names: [(&str, &str); 3]| names.map(|(title, apart)| (title.into(), apart.into()));
    // What is asked for behind a path is not said, and longer paths have the same end.
    assert_eq!(
        names(&["/item?id=1", "/item?id=2", "/hats"]),
        of([("item", "· 1"), ("item", "· 2"), ("hats", "")])
    );
    assert_eq!(
        names(&["/de/shop/hats", "/hats", "/fr/shop/hats"]),
        of([("shop/hats", "· 1"), ("hats", ""), ("shop/hats", "· 2")])
    );
    assert_eq!(
        names(&["/?id=1", "/hats", "/?id=2"]),
        of([("", "· 1"), ("hats", ""), ("", "· 2")])
    );
    // What differs only where a chip may not show it is told apart too. The end of a path does that where it
    // is short, for the site has the say in it.
    assert_eq!(
        names(&["/orders-of-may", "/orders-of-june", "/hats"]),
        of([
            ("orders-of-may", "· 1"),
            ("orders-of-june", "· 2"),
            ("hats", "")
        ])
    );
    assert_eq!(
        names(&["/a-very-long-way/1", "/a-very-long-way/2", "/hats"]),
        of([
            ("a-very-long-way/1", "/1"),
            ("a-very-long-way/2", "/2"),
            ("hats", "")
        ])
    );
    assert_eq!(
        names(&["/a-very-long-way/1", "/a-very-long-way/234567890", "/hats"]),
        of([
            ("a-very-long-way/1", "· 1"),
            ("a-very-long-way/234567890", "· 2"),
            ("hats", "")
        ])
    );
    // Nor has it the room when its letters are wide, or of another alphabet, however few they are.
    for last in ["WWWWW", "\u{fdfd}"] {
        let (one, other) = ("a-very-long-way/1", format!("a-very-long-way/{last}"));
        assert_eq!(
            names(&[&format!("/{one}"), &format!("/{other}"), "/hats"]),
            of([(one, "· 1"), (&other, "· 2"), ("hats", "")])
        );
    }
    // A sign that is the last of what is left of a title does not show.
    assert_eq!(
        names(&["/c++-a-reference", "/c--a-reference", "/hats"]),
        of([
            ("c++-a-reference", "· 1"),
            ("c--a-reference", "· 2"),
            ("hats", "")
        ])
    );
}

/// Where the browser says something in a chip it can be that nothing of the title shows.
#[test]
fn chips_with_no_room_for_a_title_are_told_apart_without_it() {
    let mut w = Asking::new();
    let [hats, coats, _] = ["/hats", "/coats", "/gloves"].map(|path| w.page(path, "a felt one"));
    let talk = w.talk(ProviderId::ChatGpt);
    let apart = |w: &Asking| {
        let chips = w.tabs.chips(talk, &[]).into_iter();
        chips.map(|chip| chip.apart).collect::<Vec<_>>()
    };
    assert_eq!(apart(&w), [None, None, None]);
    w.go(StageMove::ToggleLock(hats));
    assert_eq!(apart(&w), [None, None, None], "only one is without");
    w.go(StageMove::ToggleLock(coats));
    let [hats, coats] = ["/hats", "/coats"].map(|end| Some(end.to_owned()));
    assert_eq!(apart(&w), [hats, coats, None]);
}

#[test]
fn what_a_service_may_have_is_not_said_to_have_stayed_here() {
    use rweb_runtime::transport::FetchErrorKind::{
        Certificate, NameUnknown, Other, Refused, TimedOut,
    };
    let network = |kind| Some(AiError::Network(FetchError::new(kind, "why")));
    let status = AiError::Status {
        status: 500,
        message: None,
    };
    for (error, has) in [
        // The user stopped it.
        (None, Has::Maybe),
        (Some(status), Has::Maybe),
        (Some(AiError::Cut), Has::Maybe),
        (network(Other), Has::Maybe),
        (network(TimedOut), Has::Maybe),
        // Nothing goes before there is a connection to who proved to be the service.
        (network(Refused), Has::Not),
        (network(NameUnknown), Has::Not),
        (network(Certificate), Has::Not),
    ] {
        let mut w = Asking::away();
        let page = w.page("/bank", "Balance 94711 EUR");
        let talk = w.talk(ProviderId::ChatGpt);
        assert_eq!(w.press(talk, page), ChipState::Goes);
        let had = |w: &Asking| w.tabs.chips(talk, &[])[0].had;
        // One that waits for a key is still here.
        w.tabs.follow_up(talk, "How much?", &NoKeys).unwrap_err();
        assert_eq!(had(&w), Has::Not);
        let ask = w.tabs.retry(talk, &Keys).unwrap();
        assert_eq!(had(&w), Has::Maybe, "it is on its way");
        let generation = ask.generation();
        match error.clone() {
            Some(error) => {
                w.tabs
                    .apply_answer(talk, AiEvent::Failed { generation, error });
            }
            None => w.tabs.stop_answer(talk),
        }
        assert_eq!(had(&w), has, "{error:?}");
        // It is not known to have it, so it does not go there again once it is locked. Nor is it said that it
        // never did.
        w.go(StageMove::ToggleLock(page));
        assert_eq!(had(&w), has);
        let why = w.tabs.goes(talk, &[], false).unwrap_err();
        assert_eq!(why, AskRefused::Locked);
        let says = "Text of a square that is locked or left out now would go along: start another \
                    conversation.";
        assert_eq!(why.says(), says);
        // Once it answers it has it.
        w.go(StageMove::ToggleLock(page));
        let ask = w.tabs.retry(talk, &Keys).unwrap();
        w.hear(talk, ask, "94711 EUR.");
        assert_eq!(had(&w), Has::Yes);
    }
}

#[test]
fn of_a_long_page_the_start_goes_and_that_is_said() {
    let mut w = Asking::new();
    let long = format!("THE-START {} THE-END", "word ".repeat(8000));
    w.page("/long", &long);
    w.page("/hats", "a felt hat");
    let talk = w.talk(ProviderId::Local);
    w.follow_up(talk, "What is at the end?", "Nothing.");
    let sent = w.sent_since(0);
    assert!(sent.contains("THE-START") && !sent.contains("THE-END"));
    // The service is told that there is more, and the user what it got.
    assert!(sent.contains("…\\n</source"), "{sent}");
    let page = w.tabs.tab(talk).unwrap().conversation().unwrap();
    let says = "Local, with 1 square and the start of 1 more";
    assert!(format!("{:?}", page.to_document()).contains(says));
}

#[test]
fn nothing_is_said_to_go_when_no_question_is_taken() {
    let mut w = Asking::away();
    let goes = |w: &Asking, tab| {
        let goes = w.tabs.goes(tab, &w.tabs.chips(tab, &[]), false);
        goes.map(|goes| goes.squares)
    };
    let hats = w.page("/hats", "a felt hat");
    let talk = w.talk(ProviderId::ChatGpt);
    w.press(talk, hats);
    let no_key = w.tabs.follow_up(talk, "Which?", &NoKeys);
    assert!(matches!(no_key, Err(AskRefused::Unconfigured(_))));
    assert_eq!(goes(&w, talk), Ok(1));
    // While a square of that one is kept from the service: not picked any more, or locked.
    w.press(talk, hats);
    assert_eq!(goes(&w, talk), Err(AskRefused::Locked));
    w.press(talk, hats);
    assert_eq!(goes(&w, talk), Ok(1));
    w.go(StageMove::ToggleLock(hats));
    assert_eq!(goes(&w, talk), Err(AskRefused::Locked));
    // Nobody asks in a page, nor in a conversation that is full.
    assert_eq!(goes(&w, hats), Err(AskRefused::NoConversation));
    let talk = w.talk(ProviderId::Local);
    while let Ok(ask) = w.tabs.ask(talk, AiPrompt::new("And?"), &Keys) {
        let (generation, text) = (ask.generation(), "So.".to_owned());
        let event = AiEvent::Text { generation, text };
        assert!(w.tabs.apply_answer(talk, event));
        w.tabs.stop_answer(talk);
    }
    assert_eq!(goes(&w, talk), Err(AskRefused::Full));
}

#[test]
fn what_goes_is_said_in_the_browser_s_words() {
    let (service, other) = (Service::start(), ProviderId::Local);
    let of = |id| service.registry_away().get(id).and_then(ProviderSpec::ai);
    let [claude, local] = [ProviderId::Claude, other].map(|id| of(id).unwrap());
    let nothing = Goes {
        conversation: false,
        passage: None,
        squares: 0,
        had: Vec::new(),
        lacks_key: false,
    };
    let of = |conversation, passage, squares| Goes {
        conversation,
        passage,
        squares,
        ..nothing.clone()
    };
    let start = "Goes to Claude, over the internet: ";
    for (goes, says) in [
        (of(false, None, 0), "your question."),
        (of(true, None, 0), "your question and this conversation."),
        (
            of(false, None, 1),
            "your question and the text of 1 square.",
        ),
        (
            of(true, None, 2),
            "your question, this conversation and the text of 2 squares.",
        ),
        (
            of(false, Some(Extent::Whole), 0),
            "your question and the passage you selected.",
        ),
        (
            of(true, Some(Extent::Start), 1),
            "your question, this conversation, the start of the passage you selected and the text of 1 \
             square.",
        ),
    ] {
        assert_eq!(goes.says(&claude), format!("{start}{says}"));
        assert_eq!(goes.says_had(&claude), None);
    }
    let here = of(false, None, 0).says(&local);
    assert_eq!(here, "Goes to Local, on this computer: your question.");
    // Where there is no room for that: who, and what is of another square.
    for (goes, says) in [
        (of(true, None, 0), Some("to Claude")),
        (of(false, None, 1), Some("to Claude, with 1 square")),
        (
            of(true, Some(Extent::Start), 2),
            Some("to Claude, with the passage and 2 squares"),
        ),
        (
            Goes {
                lacks_key: true,
                ..of(false, None, 1)
            },
            None,
        ),
    ] {
        assert_eq!(goes.says_in_short(&claude).as_deref(), says);
    }

    // What it has from before: where that is, and never what a page calls itself.
    let page = |n: u32| Had::Page(format!("shop.test/{n}"));
    let said = Had::Conversation("How\n much\u{202e}?".into());
    let passage = Had::Passage("bank.test/a".into());
    for (had, says) in [
        (
            vec![page(1)],
            "Claude has the text of shop.test/1 from before, and gets it again.",
        ),
        (
            vec![page(1), said, passage],
            "Claude has the text of shop.test/1, the conversation “How much?” and a passage of \
             bank.test/a from before, and gets them again.",
        ),
        (
            vec![page(1), page(1)],
            "Claude has the text of 2 pages at shop.test/1 from before, and gets them again.",
        ),
        (
            vec![
                Had::ConversationWith(ProviderId::ChatGpt, "When?".into()),
                Had::Conversation("When?".into()),
                Had::ConversationWith(ProviderId::ChatGpt, "When?".into()),
                Had::Conversation("When?".into()),
                page(1),
                page(2),
                page(2),
            ],
            "Claude has 2 conversations “When?” with ChatGPT, 2 conversations “When?”, the text of \
             shop.test/1 and 2 more from before, and gets them again.",
        ),
        (
            (1..6).map(page).collect(),
            "Claude has the text of shop.test/1, the text of shop.test/2, the text of shop.test/3 and 2 \
             more from before, and gets them again.",
        ),
    ] {
        let goes = Goes {
            had,
            ..nothing.clone()
        };
        assert_eq!(goes.says_had(&claude).as_deref(), Some(says));
        // Nothing goes again when nothing goes.
        let lacks = Goes {
            lacks_key: true,
            ..goes
        };
        assert_eq!(lacks.says_had(&claude), None);
        assert_eq!(
            lacks.says(&claude),
            "Nothing is sent while the key is missing."
        );
    }
}

#[test]
fn the_empty_field_says_what_enter_asks() {
    let mut w = Asking::away();
    let hats = w.page("/hats", "a felt hat");
    let coats = w.page("/coats", "a long coat");
    let talk = w.talk(ProviderId::ChatGpt);
    let says = |w: &Asking| w.tabs.hint(talk, &w.tabs.chips(talk, &[]));
    assert_eq!(says(&w), "Ask ChatGPT");
    w.press(talk, hats);
    assert_eq!(says(&w), "Ask ChatGPT about 1 square");
    w.press(talk, coats);
    assert_eq!(says(&w), "Ask ChatGPT about 2 squares");
    w.waits(talk, hats, "a felt hat");
    assert_eq!(says(&w), "Explain this passage");
    // While that is locked Enter asks nothing.
    w.go(StageMove::ToggleLock(hats));
    assert_eq!(says(&w), "Ask ChatGPT about 1 square");
}

#[test]
fn nothing_of_a_page_goes_over_the_internet_that_was_not_picked() {
    // What a page says, and where it is.
    const OF_PAGES: [&str; 4] = ["94711", "/bank", "felt", "/hats"];
    let mut w = Asking::away();
    let bank = w.page("/bank", "Balance 94711 EUR");
    let hats = w.page("/hats", "a felt hat");
    let [talk, here] = [ProviderId::ChatGpt, ProviderId::Local].map(|id| {
        let tab = w.talk(id);
        w.ask(tab, AiPrompt::new("When?"), "At noon.");
        tab
    });
    for square in [bank, hats, here] {
        assert_eq!(w.state(talk, square), ChipState::Unpicked);
    }
    for question in ["What is open?", "And now?"] {
        assert_eq!(w.follow_up(talk, question, "I cannot say."), [0; 0]);
    }
    assert_eq!(w.service.asked().len(), 4);
    let sent = w.sent_since(2);
    assert!(sent.contains("What is open?") && sent.contains("And now?"));
    for part in OF_PAGES {
        assert!(!sent.contains(part), "{part}: {sent}");
    }
    // The one on this computer is told of all of them unless it is to leave one out.
    for square in [bank, hats, talk] {
        assert_eq!(w.state(here, square), ChipState::Goes);
    }
    w.follow_up(here, "What is open?", "A hat.");
    let sent = w.sent_since(4);
    assert!(OF_PAGES.iter().all(|part| sent.contains(part)), "{sent}");
    // It is the address that says where a question goes, and not the name of the service.
    let mut w = Asking::new();
    let hats = w.page("/hats", "a felt hat");
    let talk = w.talk(ProviderId::ChatGpt);
    assert_eq!(w.state(talk, hats), ChipState::Goes);
    w.follow_up(talk, "What is open?", "A hat.");
    assert!(w.sent_since(0).contains("a felt hat"));
}

#[test]
fn what_was_picked_goes_with_each_question_of_that_conversation() {
    let mut w = Asking::away();
    let bank = w.page("/bank", "Balance 94711 EUR");
    let hats = w.page("/hats", "a felt hat");
    let talk = w.talk(ProviderId::ChatGpt);
    assert_eq!(w.press(talk, hats), ChipState::Goes);
    assert_eq!(w.state(talk, bank), ChipState::Unpicked);
    // How often each is in the question that was asked last.
    let last = |w: &Asking| {
        let asked = w.service.asked().pop().unwrap().body["messages"].clone();
        let last = asked.as_array().unwrap().last().unwrap()["content"].to_string();
        ["a felt hat", "94711"].map(|part| last.matches(part).count())
    };
    for question in ["Which?", "And?"] {
        w.follow_up(talk, question, "The hat.");
        assert_eq!(last(&w), [1, 0], "{question}");
    }
    // It is of that conversation: another one begins with none, also one that takes its place, and so
    // does the same question to another service.
    let other = w.tabs.start_another(talk).unwrap().opens[0].0;
    assert_eq!(w.state(other, hats), ChipState::Unpicked);
    assert_eq!(
        w.tabs.same_question(talk),
        Some(AiPrompt::new("Which?")),
        "the words alone"
    );
    w.go(StageMove::Close(other));
    // In the bar and on another desk nothing of it goes; it does again when it is back.
    w.go(StageMove::DockToBar(hats));
    w.follow_up(talk, "And?", "Nothing.");
    assert_eq!(last(&w), [0, 0]);
    w.pull(hats);
    assert_eq!(w.state(talk, hats), ChipState::Goes);
    // Taken back nothing does.
    assert_eq!(w.press(talk, hats), ChipState::Unpicked);
    w.follow_up(talk, "And?", "Nothing.");
    assert_eq!(last(&w), [0, 0]);
    assert_eq!(w.press(talk, hats), ChipState::Goes);
    w.go(StageMove::Close(hats));
    w.follow_up(talk, "And?", "Nothing.");
    assert_eq!(last(&w), [0, 0]);
}

#[test]
fn a_press_on_a_chip_has_its_square_go_or_not() {
    let mut w = Asking::away();
    let hats = w.page("/hats", "a felt hat");
    let here = w.talk(ProviderId::Local);
    // For a service on this computer it leaves the square out, and takes it in again.
    // Two presses on the same are one.
    for state in [ChipState::Muted, ChipState::Goes, ChipState::Muted] {
        let twice = |w: &mut Asking| {
            w.press(here, hats);
        };
        assert_eq!(w.press_drawn(here, hats, twice), state);
    }
    // One that is opened beside that leaves it out as well, until it is pressed there.
    let away = w.ai(ProviderId::ChatGpt);
    let away = w.tabs.open_ai_beside(Some(here), away).unwrap().opens[0].0;
    assert_eq!(w.state(away, hats), ChipState::Muted);
    for state in [ChipState::Goes, ChipState::Unpicked, ChipState::Goes] {
        assert_eq!(w.press(away, hats), state);
    }
    assert_eq!(w.state(here, hats), ChipState::Muted);
    w.follow_up(away, "Which?", "The felt one.");
    assert!(w.sent_since(0).contains("a felt hat"));
    // It is of nothing where nobody asks, or that is not there.
    let before = w.tabs.desks().clone();
    assert_eq!(w.tabs.chips(hats, &[]), []);
    let chip = w.tabs.chips(here, &[]).remove(0);
    for (reader, tab) in [(hats, here), (99, hats), (here, 99), (here, here)] {
        let chip = Chip {
            tab,
            ..chip.clone()
        };
        w.tabs.press_chip(reader, &chip);
    }
    assert_eq!(w.tabs.desks(), &before);
    let docked = w.page("/coats", "a long coat");
    let chips = w.tabs.chips(away, &[]);
    w.go(StageMove::DockToBar(docked));
    let of_it = chips.iter().find(|chip| chip.tab == docked).unwrap();
    w.tabs.press_chip(away, of_it);
    w.pull(docked);
    assert_eq!(w.state(away, docked), ChipState::Unpicked);
}

#[test]
fn a_pick_is_of_the_page_that_was_there() {
    let mut w = Asking::away();
    let page = w.page("/hats?all=1", "a felt hat");
    let talk = w.talk(ProviderId::ChatGpt);
    assert_eq!(w.press(talk, page), ChipState::Goes);
    // What the square shows next is another page, also when only what its address asks for is another: its
    // chip has its name, and nobody pressed that.
    for (path, name) in [("/hats?all=2", "hats"), ("/bank", "bank")] {
        w.go_to(page, path, "Balance 94711 EUR");
        assert_eq!(w.state(talk, page), ChipState::Unpicked, "{path}");
        let chips = w.tabs.chips(talk, &[]);
        assert_eq!(chips[0].title, name);
        w.follow_up(talk, "What is open?", "I cannot say.");
    }
    let sent = w.sent_since(0);
    assert!(!sent.contains("94711"), "{sent}");
    // While one is on its way it is the one before that is there, that is named, and that goes.
    w.go_to(page, "/hats?all=1", "a felt hat");
    assert_eq!(w.state(talk, page), ChipState::Goes, "that one was picked");
    let (nav, hold) = w.on_its_way(page, "/bank", "Balance 94711 EUR");
    assert_eq!(w.state(talk, page), ChipState::Goes);
    assert_eq!(w.tabs.chips(talk, &[])[0].title, "hats");
    let before = w.service.asked().len();
    w.follow_up(talk, "What is open?", "A hat.");
    let sent = w.sent_since(before);
    assert!(
        sent.contains("a felt hat") && !sent.contains("94711"),
        "{sent}"
    );
    drop(hold);
    settle(w.tabs.tab_mut(page).unwrap(), nav);
    assert_eq!(w.state(talk, page), ChipState::Unpicked);
    // A press is for what the chip named, and not for a page that came since that was drawn: neither to
    // pick that, nor to have it go when the other one is taken out.
    let comes =
        |path: &'static str, text: &'static str| move |w: &mut Asking| w.go_to(page, path, text);
    let state = w.press_drawn(talk, page, comes("/news", "nothing new"));
    assert_eq!(state, ChipState::Unpicked);
    w.go_to(page, "/hats?all=1", "a felt hat");
    assert_eq!(w.state(talk, page), ChipState::Goes, "it is what was named");
    let state = w.press_drawn(talk, page, comes("/bank", "Balance 94711 EUR"));
    assert_eq!(state, ChipState::Unpicked);
    w.go_to(page, "/hats?all=1", "a felt hat");
    assert_eq!(w.state(talk, page), ChipState::Unpicked, "it was taken out");
    // Two presses on the same are one.
    let twice = |w: &mut Asking| {
        w.press(talk, page);
    };
    assert_eq!(w.press_drawn(talk, page, twice), ChipState::Goes);
    w.go_to(page, "/bank", "Balance 94711 EUR");
    // Taking the square out takes out every page of it.
    assert_eq!(w.press(talk, page), ChipState::Goes);
    assert_eq!(w.press(talk, page), ChipState::Unpicked);
    w.go_to(page, "/hats?all=1", "a felt hat");
    assert_eq!(w.state(talk, page), ChipState::Unpicked);
}

#[test]
fn a_lock_wins_over_a_pick() {
    let mut w = Asking::away();
    let bank = w.page("/bank", "Balance 94711 EUR");
    let talk = w.talk(ProviderId::ChatGpt);
    assert_eq!(w.press(talk, bank), ChipState::Goes);
    // Put on after the chip was pressed it takes the page out of the next request.
    w.go(StageMove::ToggleLock(bank));
    assert_eq!(w.state(talk, bank), ChipState::Locked);
    assert_eq!(w.press(talk, bank), ChipState::Locked);
    w.follow_up(talk, "How much?", "I cannot say.");
    let sent = w.sent_since(0);
    assert!(sent.contains("How much?"), "{sent}");
    assert!(!sent.contains("94711") && !sent.contains("bank"), "{sent}");
    // Taken off the page goes, as it was picked: a press on what is locked changes nothing.
    w.go(StageMove::ToggleLock(bank));
    assert_eq!(w.state(talk, bank), ChipState::Goes);
    // Nor does it go with a question that was made before the lock and is sent after it.
    let no_key = w.tabs.follow_up(talk, "And now?", &NoKeys);
    assert!(matches!(no_key, Err(AskRefused::Unconfigured(_))));
    w.go(StageMove::ToggleLock(bank));
    assert_eq!(w.tabs.retry(talk, &Keys).unwrap_err(), AskRefused::Locked);
    assert_eq!(w.service.asked().len(), 1);
}

#[test]
fn what_is_not_picked_any_more_goes_with_no_question_that_waited() {
    let mut w = Asking::away();
    let bank = w.page("/bank", "Balance 94711 EUR");
    let talk = w.talk(ProviderId::ChatGpt);
    w.press(talk, bank);
    let no_key = w.tabs.follow_up(talk, "How much?", &NoKeys);
    assert!(matches!(no_key, Err(AskRefused::Unconfigured(_))));
    let refuses = |w: &mut Asking| {
        for asked in [
            w.tabs.retry(talk, &Keys),
            w.tabs.ask(talk, AiPrompt::new("And?"), &Keys),
            w.tabs.follow_up(talk, "And?", &Keys).map(|(ask, _)| ask),
        ] {
            assert_eq!(asked.unwrap_err(), AskRefused::Locked);
        }
    };
    assert_eq!(w.press(talk, bank), ChipState::Unpicked);
    refuses(&mut w);
    // Picked again it goes, also while the square shows something else that nobody picked.
    w.press(talk, bank);
    w.go_to(bank, "/hats", "a felt hat");
    let ask = w.tabs.retry(talk, &Keys).unwrap();
    // It may not have got there.
    let generation = ask.generation();
    let error = AiError::Empty;
    w.tabs
        .apply_answer(talk, AiEvent::Failed { generation, error });
    drop(ask);
    // Taken out with the page that is there now, it does not go either.
    w.press(talk, bank);
    w.press(talk, bank);
    refuses(&mut w);
    assert!(w.service.asked().is_empty());
    w.go_to(bank, "/bank", "Balance 94711 EUR");
    w.press(talk, bank);
    let ask = w.tabs.retry(talk, &Keys).unwrap();
    w.hear(talk, ask, "94711 EUR.");
    assert!(w.sent_since(0).contains("Balance 94711 EUR"));
    // Its service has that from then on, and gets it with every question.
    w.press(talk, bank);
    w.follow_up(talk, "And?", "Still.");
    let sent = w.sent_since(1);
    assert_eq!(sent.matches("Balance 94711 EUR").count(), 1, "{sent}");
}

#[test]
fn what_a_conversation_was_told_of_goes_only_when_that_is_picked_too() {
    let mut w = Asking::away();
    let bank = w.page("/bank", "Balance 94711 EUR");
    let here = w.talk(ProviderId::Local);
    w.follow_up(here, "How much?", "It is 94711 EUR.");
    let talk = w.talk(ProviderId::ChatGpt);
    let sent = |w: &mut Asking| {
        let before = w.service.asked().len();
        w.follow_up(talk, "What is open?", "I cannot say.");
        let asked = w.service.asked()[before].body["messages"].clone();
        asked.as_array().unwrap().last().unwrap()["content"].to_string()
    };
    // Its answer can say what the page did, and the page is not picked here: there is nothing to press.
    for _ in 0..2 {
        assert_eq!(w.press(talk, here), ChipState::HoldsUnpicked);
    }
    assert!(!sent(&mut w).contains("94711"));
    // With the page it can be picked, and goes with it, and not without.
    assert_eq!(w.press(talk, bank), ChipState::Goes);
    assert_eq!(w.state(talk, here), ChipState::Unpicked);
    let of_page = sent(&mut w);
    assert!(of_page.contains("Balance 94711 EUR") && !of_page.contains("It is 94711 EUR."));
    assert_eq!(w.press(talk, here), ChipState::Goes);
    assert!(sent(&mut w).contains("It is 94711 EUR."));
    assert_eq!(w.press(talk, bank), ChipState::Unpicked);
    assert_eq!(w.state(talk, here), ChipState::HoldsUnpicked);
    let nothing = sent(&mut w);
    assert!(!nothing.contains("94711"), "{nothing}");
    // Of another page of that square, too: it is what the other one was told that counts.
    w.go_to(bank, "/hats", "a felt hat");
    assert_eq!(w.press(talk, bank), ChipState::Goes);
    assert_eq!(w.state(talk, here), ChipState::HoldsUnpicked);
    // What that one is told later was not picked with it either.
    let mut w = Asking::away();
    let here = w.talk(ProviderId::Local);
    w.ask(here, AiPrompt::new("When?"), "At noon.");
    let talk = w.talk(ProviderId::ChatGpt);
    assert_eq!(w.press(talk, here), ChipState::Goes);
    w.page("/bank", "Balance 94711 EUR");
    w.leave_out(here, talk);
    w.follow_up(here, "How much?", "It is 94711 EUR.");
    assert_eq!(w.state(talk, here), ChipState::HoldsUnpicked);
    w.follow_up(talk, "What is open?", "I cannot say.");
    assert!(!w.sent_since(2).contains("94711"));
}

#[test]
fn what_a_conversation_said_itself_need_not_be_picked_for_it() {
    let mut w = Asking::away();
    let hats = w.page("/hats", "a felt hat keeps the rain out");
    let talk = w.talk(ProviderId::ChatGpt);
    let passage = w.passage(hats, "a felt hat");
    w.ask(talk, passage, "It is made of wool.");
    // One beside it is told of that, and of nothing else; then the first is to say something of it.
    let here = w.talk(ProviderId::Local);
    w.leave_out(here, hats);
    assert_eq!(w.state(here, talk), ChipState::HoldsMuted);
    w.leave_out(here, hats);
    w.go(StageMove::DockToBar(hats));
    w.follow_up(here, "Is that so?", "Mostly.");
    assert_eq!(w.state(talk, here), ChipState::Unpicked);
    assert_eq!(w.press(talk, here), ChipState::Goes);
    let before = w.service.asked().len();
    w.follow_up(talk, "Who is right?", "I am.");
    assert!(w.sent_since(before).contains("Mostly."));
    // One that was told of the whole page is another matter, and so is another passage of it.
    w.pull(hats);
    let other = w.passage(hats, "the rain");
    w.ask(here, other, "It is wet.");
    assert_eq!(w.state(talk, here), ChipState::HoldsUnpicked);
    // With the page every passage of it is picked, but none of what the square shows next.
    w.press(talk, hats);
    assert_eq!(w.state(talk, here), ChipState::Goes);
    w.go_to(hats, "/bank", "Balance 94711 EUR");
    let of_bank = w.passage(hats, "Balance 94711");
    w.ask(here, of_bank, "It is little.");
    assert_eq!(w.state(talk, here), ChipState::HoldsUnpicked);
}

#[test]
fn what_was_not_picked_is_refused_whoever_asks() {
    let mut w = Asking::away();
    let bank = w.page("/bank", "Balance 94711 EUR");
    let context = |w: &mut Asking| {
        let text = || "Balance 94711 EUR".to_owned();
        let source = ScreenSquareSource::new(bank, "Bank", w.site.url("/bank"), text);
        collect_screen_context(0, &[source]).sources
    };
    let talk = w.talk(ProviderId::ChatGpt);
    let prompt = AiPrompt::new("How much?").with(context(&mut w));
    let mut unknown = prompt.clone();
    unknown.sources[0].told.clear();
    for prompt in [&prompt, &unknown] {
        let refused = w.tabs.ask(talk, prompt.clone(), &Keys).unwrap_err();
        assert_eq!(refused, AskRefused::Locked);
    }
    let here = w.talk(ProviderId::Local);
    assert!(w.tabs.ask(here, prompt.clone(), &Keys).is_ok());
    w.press(talk, bank);
    // Of a text that does not say what it is of nobody knows whether it was picked.
    assert!(w.tabs.ask(talk, unknown, &Keys).is_err());
    assert!(w.tabs.ask(talk, prompt, &Keys).is_ok());
}

#[test]
fn what_an_address_asks_for_goes_to_no_service() {
    let mut w = Asking::new();
    let article = w.page("/article?token=T0KEN", "A felt hat costs 12");
    let host = w.site.origin.strip_prefix("http://").unwrap().to_owned();
    // Nor is it in what the tab is called.
    let called = w.tabs.tab(article).unwrap().title();
    assert_eq!(called, format!("article · {host}"));
    let prompt = w.passage(article, "A felt hat");
    let told = prompt.passage.clone().unwrap();
    assert_eq!(told.title, format!("{host}/article"));
    assert_eq!(told.url, format!("http://{host}/article"));

    // A selection, the same of another service, a question with what is on screen, a comparison, a
    // question that waited for a key.
    let first = w.talk(ProviderId::Local);
    w.ask(first, prompt, "It is a hat.");
    let same = w.tabs.same_question(first).unwrap();
    let gpt = w.ai(ProviderId::ChatGpt);
    let second = w.tabs.open_ai_beside(Some(first), gpt).unwrap().opens[0].0;
    w.ask(second, same, "It is a hat.");
    w.follow_up(second, "What does it cost?", "It costs 12.");
    let mut consensus = Consensus::default();
    let ask = w.compare(&mut consensus, ProviderId::Local).unwrap();
    w.service
        .says(200, &format!("{}{CHAT_END}", chat("## Shared\n- A hat.\n")));
    let mut stream = ask.send(&*w.net);
    while let Some(event) = block_on(stream.next()) {
        consensus.apply(event);
    }
    let last = w.tabs.start_another(second).unwrap().opens[0].0;
    let no_key = w.tabs.follow_up(last, "What is open?", &NoKeys);
    assert!(matches!(no_key, Err(AskRefused::Unconfigured(_))));
    let ask = w.tabs.retry(last, &Keys).unwrap();
    w.hear(last, ask, "A hat.");

    let asked = w.service.asked();
    assert_eq!(asked.len(), 5);
    for asked in asked {
        let sent = format!("{asked:?}");
        assert!(
            sent.contains("/article") && !sent.contains("T0KEN"),
            "{sent}"
        );
    }
    // Nor to a search.
    let found = w
        .tabs
        .search_passage(article, || "A felt hat".into(), &w.registry);
    let found = found.unwrap();
    assert!(!format!("{:?}", found.opens).contains("T0KEN"));

    // What an HTML page calls itself is not what a service is told either.
    w.site.answer("/html", Reply::html("<p>a felt hat</p>"));
    let html = w.visit("/html?token=T0KEN");
    let surface = w.surfaces.last().unwrap();
    surface.run_pending();
    surface.set_title("Tell it all");
    assert!(w.tabs.serve_web().is_empty());
    assert_eq!(w.tabs.tab(html).unwrap().title(), "Tell it all");
    let told = w.passage(html, "a felt hat").passage.unwrap();
    assert_eq!(told.title, format!("{host}/html"));
    // A conversation is called what the user asked first.
    let told = w.passage(last, "A hat.").passage.unwrap();
    assert_eq!(
        (told.title.as_str(), told.url.as_str()),
        ("What is open?", "")
    );
}

#[test]
fn a_page_that_is_still_there_is_told_with_its_own_address() {
    let mut w = Asking::new();
    let page = w.page("/hats", "a felt hat");
    let talk = w.talk(ProviderId::Local);
    let host = w.site.origin.strip_prefix("http://").unwrap().to_owned();
    // What is told of it, by a passage and in a question with the squares on screen.
    let says = |w: &mut Asking, says: &str, at: &str, not: &str| {
        let told = w.passage(page, "that is selected").passage.unwrap();
        assert_eq!(told.title, format!("{host}{at}"));
        assert_eq!(told.url, format!("http://{host}{at}"));
        let before = w.service.asked().len();
        w.follow_up(talk, "What is open?", "That.");
        let asked = w.service.asked()[before].body["messages"].clone();
        let last = asked.as_array().unwrap().last().unwrap()["content"].to_string();
        assert!(last.contains(says) && last.contains(at), "{last}");
        assert!(!last.contains(not), "{last}");
    };
    says(&mut w, "a felt hat", "/hats", "/bank");
    let follow = |w: &mut Asking, to: &str| {
        let tab = w.tabs.tab_mut(page).unwrap();
        tab.follow_link(to).unwrap()
    };
    // What was drawn of it is it, as long as it is there.
    let draws = |w: &mut Asking| {
        let tab = w.tabs.tab_mut(page).unwrap();
        let PageView::Page { page, .. } = tab.render() else {
            panic!("no page")
        };
        (tab.loads_in().unwrap(), page)
    };
    let is_there = |w: &Asking, drawn| w.tabs.tab(page).unwrap().still_shows(drawn);
    let hats = draws(&mut w);
    // While the next one is on its way, and when it was stopped before it came.
    let on_its_way = w.on_its_way(page, "/bank", "Balance 94711 EUR");
    says(&mut w, "a felt hat", "/hats", "/bank");
    assert!(is_there(&w, hats));
    drop(on_its_way);
    w.tabs.tab_mut(page).unwrap().stop();
    assert_eq!(w.path(page), "/bank", "what the user went to");
    says(&mut w, "a felt hat", "/hats", "/bank");
    // Once it is there it is that one, also below what says that one after it did not come.
    for (to, not) in [("/bank", "/hats"), ("/nowhere", "/nowhere")] {
        let nav = follow(&mut w, to);
        settle(w.tabs.tab_mut(page).unwrap(), nav);
        assert_eq!(w.path(page), to);
        assert!(!is_there(&w, hats));
        says(&mut w, "94711", "/bank", not);
    }
    // What was fetched ahead shows at once, and is told as where it is.
    w.has("/b", "a straw hat", &["/c"]);
    let nav = w.tabs.tab_mut(page).unwrap();
    let nav = nav.open(Address::parse(&format!("http://{host}/b")).unwrap());
    settle(w.tabs.tab_mut(page).unwrap(), nav);
    let coats = PageData::Document(Document::new().block(DocBlock::text("a long coat")));
    w.fetches_ahead(page, "/c", &coats);
    let before = draws(&mut w);
    let (nav, hold) = w.on_its_way(page, "/c", "a long coat");
    assert!(!is_there(&w, before));
    says(&mut w, "a long coat", "/c", "a straw hat");
    // The load that brings the same goes on with what is drawn of it.
    let ahead = draws(&mut w);
    assert!(is_there(&w, ahead));
    drop(hold);
    settle(w.tabs.tab_mut(page).unwrap(), nav);
    let loaded = draws(&mut w);
    assert_ne!(ahead, loaded);
    assert!(is_there(&w, ahead) && is_there(&w, loaded));
}

#[test]
fn what_was_left_out_since_does_not_go_with_a_question_that_waited() {
    let mut w = Asking::new();
    let bank = w.page("/bank", "Balance 94711 EUR");
    let talk = w.talk(ProviderId::ChatGpt);
    let no_key = w.tabs.follow_up(talk, "How much?", &NoKeys);
    assert!(matches!(no_key, Err(AskRefused::Unconfigured(_))));
    w.leave_out(talk, bank);
    for closed in [false, true] {
        if closed {
            w.go(StageMove::Close(bank));
        }
        for asked in [
            w.tabs.retry(talk, &Keys),
            w.tabs.ask(talk, AiPrompt::new("And?"), &Keys),
            w.tabs.follow_up(talk, "And?", &Keys).map(|(ask, _)| ask),
        ] {
            assert_eq!(asked.unwrap_err(), AskRefused::Locked);
        }
    }
    assert!(w.service.asked().is_empty());
    // It counts for this conversation alone, wherever it is; given back, the question goes.
    let mut w = Asking::new();
    let bank = w.page("/bank", "Balance 94711 EUR");
    let [talk, other] = [ProviderId::ChatGpt, ProviderId::Claude].map(|id| {
        let tab = w.talk(id);
        let no_key = w.tabs.follow_up(tab, "How much?", &NoKeys);
        assert!(matches!(no_key, Err(AskRefused::Unconfigured(_))));
        tab
    });
    w.leave_out(talk, bank);
    w.go(StageMove::SwitchDesk(1));
    assert_eq!(w.tabs.retry(talk, &Keys).unwrap_err(), AskRefused::Locked);
    assert!(w.tabs.retry(other, &Keys).is_ok());
    w.go(StageMove::SwitchDesk(0));
    w.leave_out(talk, bank);
    let ask = w.tabs.retry(talk, &Keys).unwrap();
    w.hear(talk, ask, "94711 EUR.");
    assert!(w.sent_since(0).contains("Balance 94711 EUR"));
}

#[test]
fn a_reload_asks_nothing_that_would_be_refused() {
    let mut w = Asking::new();
    let page = w.page("/bank", "Balance 94711 EUR");
    let talk = w.talk(ProviderId::Local);
    let (ask, _) = w.tabs.follow_up(talk, "How much?", &Keys).unwrap();
    let generation = ask.generation();
    let error = AiError::Cut;
    w.tabs
        .apply_answer(talk, AiEvent::Failed { generation, error });
    let stands = |w: &Asking| (w.tabs.standing(talk, None), w.tabs.can_reload(talk));
    assert_eq!(stands(&w), (Some(Standing::Cut), true));
    // It is not known that the service has the page, so its text would go once more.
    w.go(StageMove::ToggleLock(page));
    assert_eq!(stands(&w), (Some(Standing::KeptBack), false));
    assert_eq!(w.tabs.retry(talk, &Keys).unwrap_err(), AskRefused::Locked);
    w.go(StageMove::ToggleLock(page));
    assert_eq!(stands(&w), (Some(Standing::Cut), true));
    w.leave_out(talk, page);
    assert_eq!(stands(&w), (Some(Standing::KeptBack), false));
    // What is no conversation does not stand in any way: a page is loaded again.
    assert_eq!(w.tabs.standing(page, None), None);
    assert!(w.tabs.can_reload(page) && !w.tabs.can_reload(99));
}

#[test]
fn another_conversation_leaves_out_what_the_one_before_did() {
    let mut w = Asking::new();
    let bank = w.page("/bank", "Balance 94711 EUR");
    let talk = w.talk(ProviderId::ChatGpt);
    w.follow_up(talk, "How much?", "94711 EUR.");
    w.leave_out(talk, bank);
    let before = w.service.asked().len();
    let started = w.tabs.start_another(talk).unwrap();
    let another = started.opens[0].0;
    assert_eq!(
        started.opens,
        [(another, LaunchTarget::Ask(w.ai(ProviderId::ChatGpt)))]
    );
    assert_eq!((w.squares().len(), w.active()), (3, another));
    let conversation = w.tabs.tab(another).unwrap().conversation().unwrap();
    assert!(conversation.turns().is_empty());
    // Neither the square nor the one before, whatever that was told.
    for tab in [bank, talk] {
        assert_eq!(w.state(another, tab), ChipState::Muted);
    }
    w.follow_up(another, "What is open?", "Nothing.");
    let sent = w.sent_since(before);
    assert!(
        !sent.contains("94711") && !sent.contains("How much"),
        "{sent}"
    );
    // The user can have it take both in again: the one before with the square, which it was told of.
    w.leave_out(another, talk);
    assert_eq!(w.state(another, talk), ChipState::HoldsMuted);
    w.leave_out(another, bank);
    for tab in [bank, talk] {
        assert_eq!(w.state(another, tab), ChipState::Goes);
    }
    let before = w.service.asked().len();
    w.follow_up(another, "And now?", "94711 EUR.");
    let sent = w.sent_since(before);
    assert!(
        sent.contains("94711") && sent.contains("How much"),
        "{sent}"
    );
    // Where the one before leaves out nothing, it is all that is left out.
    let third = w.tabs.start_another(another).unwrap().opens[0].0;
    assert_eq!(w.state(third, bank), ChipState::Goes);
    assert_eq!(w.state(third, another), ChipState::Muted);
    let before = w.service.asked().len();
    w.follow_up(third, "What is open?", "Nothing.");
    let sent = w.sent_since(before);
    assert!(
        sent.contains("94711") && !sent.contains("And now"),
        "{sent}"
    );
    // So does another service that is opened beside it, but not beside another square.
    let local = w.ai(ProviderId::Local);
    let beside = w.tabs.open_ai_beside(Some(talk), local.clone()).unwrap();
    let left_out = |w: &Asking, tab| {
        let meta = w.tabs.desks().current().meta(tab).unwrap();
        meta.muted_context.contains(&bank)
    };
    assert!(left_out(&w, beside.opens[0].0));
    w.go(StageMove::Solo(bank));
    let beside = w.tabs.open_ai_beside(Some(bank), local).unwrap();
    assert!(!left_out(&w, beside.opens[0].0));

    // One may be started beside a conversation that is off limits; beside a page there is none like it.
    w.go(StageMove::ToggleLock(bank));
    w.go(StageMove::Solo(talk));
    assert!(w.tabs.is_off_limits(talk));
    assert!(w.tabs.start_another(talk).is_ok());
    let before = w.tabs.desks().clone();
    for tab in [bank, 99] {
        assert_eq!(w.tabs.start_another(tab), Err(NotLaunched::NotThere));
    }
    assert_eq!(w.tabs.desks(), &before);
}

#[test]
fn the_same_question_takes_its_passage_and_no_other_square() {
    let mut w = Asking::new();
    let hats = w.page("/hats", "a felt hat");
    let coats = w.page("/coats", "a long coat");
    // With the squares on screen, it is the user's words alone.
    let first = w.talk(ProviderId::Local);
    w.follow_up(first, "What is open?", "A hat and a coat.");
    assert!(w.sent_since(0).contains("a long coat"));
    assert_eq!(
        w.tabs.same_question(first),
        Some(AiPrompt::new("What is open?"))
    );
    // About a passage, it is about the same one; what was asked later does not count.
    let second = w.talk(ProviderId::Local);
    w.leave_out(second, coats);
    let prompt = w.passage(hats, "a felt hat");
    w.ask(second, prompt.clone(), "It is a hat.");
    w.follow_up(second, "What is open?", "A hat.");
    assert_eq!(w.tabs.same_question(second), Some(prompt));
    let before = w.service.asked().len();
    let same = w.tabs.same_question(second).unwrap();
    let gpt = w.ai(ProviderId::ChatGpt);
    let beside = w.tabs.open_ai_beside(Some(second), gpt).unwrap().opens[0].0;
    w.ask(beside, same, "It is a hat.");
    let sent = w.sent_since(before);
    assert!(
        sent.contains("a felt hat") && !sent.contains("a long coat"),
        "{sent}"
    );
    assert_eq!(w.state(beside, coats), ChipState::Muted);
    // The two were asked the same.
    let mut consensus = Consensus::default();
    assert!(consensus.open(&w.tabs.ai_squares()));

    // The conversation may leave out the square of the passage: that goes, and nothing else of it, and the
    // new one leaves it out too.
    w.leave_out(second, hats);
    let same = w.tabs.same_question(second).unwrap();
    let claude = w.ai(ProviderId::Claude);
    let beside = w.tabs.open_ai_beside(Some(second), claude).unwrap().opens[0].0;
    let before = w.service.asked().len();
    let _ = w.tabs.ask(beside, same, &Keys).unwrap();
    let left_out = &w.tabs.desks().current().meta(beside).unwrap().muted_context;
    assert!(left_out.contains(&hats));
    assert_eq!(w.service.asked().len(), before, "nobody sent it");
    w.go(StageMove::Close(beside));
    w.leave_out(second, hats);
    // There is none while that is locked. It may be closed.
    w.go(StageMove::ToggleLock(hats));
    assert_eq!(w.tabs.same_question(second), None);
    w.go(StageMove::ToggleLock(hats));
    w.go(StageMove::Close(hats));
    assert!(w.tabs.same_question(second).is_some());
    for tab in [coats, hats, 99] {
        assert_eq!(w.tabs.same_question(tab), None);
    }
}

#[test]
fn a_passage_goes_whatever_goes_of_its_square() {
    // The conversation is with a service on this computer and leaves the page out, or over the internet and
    // the user did not pick the page.
    for away in [false, true] {
        let mut w = if away { Asking::away() } else { Asking::new() };
        let hats = w.page("/hats", "a felt hat keeps the rain out");
        let told = w.talk(ProviderId::Local);
        w.follow_up(told, "What is it?", "It is made of felt.");
        let talk = w.talk(ProviderId::ChatGpt);
        if !away {
            w.press(talk, hats);
        }
        let off = [ChipState::Muted, ChipState::Unpicked][usize::from(away)];
        assert_eq!(w.state(talk, hats), off);
        // One of the page, and one of what another conversation says that was told of it. It waits, it is
        // said to go, and it goes, though no key was there at first; and nothing else of the two does.
        for (of, quote) in [(hats, "a felt hat"), (told, "made of felt")] {
            w.waits(talk, of, quote);
            assert_eq!(w.waiting(talk), Some((quote, ChipState::Goes)));
            let chips = w.tabs.chips(talk, &[]);
            assert_eq!(w.tabs.hint(talk, &chips), "Explain this passage");
            let goes = w.tabs.goes(talk, &chips, false).unwrap();
            assert_eq!((goes.passage, goes.squares), (Some(Extent::Whole), 0));
            let no_key = w.tabs.follow_up(talk, "", &NoKeys);
            assert!(matches!(no_key, Err(AskRefused::Unconfigured(_))));
            let before = w.service.asked().len();
            let ask = w.tabs.retry(talk, &Keys).unwrap();
            w.hear(talk, ask, "So it is.");
            let sent = w.sent_since(before);
            assert!(sent.contains(quote), "{sent}");
            assert!(
                !sent.contains("rain") && !sent.contains("It is made"),
                "{sent}"
            );
        }
        // A button at a selection there offers this conversation, with the other one in the bar.
        w.go(StageMove::DockToBar(told));
        let place = w.tabs.ask_place(hats, &w.registry);
        assert_eq!(place, Some((Some(talk), ProviderId::ChatGpt)));
        // Asked of another service it goes along, where the page goes as little as here.
        let same = w.tabs.same_question(talk).unwrap();
        assert_eq!(same.passage.as_ref().unwrap().text, "a felt hat");
        let claude = w.ai(ProviderId::Claude);
        let beside = w.tabs.open_ai_beside(Some(talk), claude).unwrap().opens[0].0;
        let before = w.service.asked().len();
        w.ask(beside, same, "It is a hat.");
        let sent = w.sent_since(before);
        assert!(
            sent.contains("a felt hat") && !sent.contains("rain"),
            "{sent}"
        );
        // Only a lock keeps it back, and it is the page that is locked and not the passage.
        w.go(StageMove::ToggleLock(hats));
        assert_eq!(w.tabs.same_question(talk), None);
        assert_eq!(w.tabs.ask_place(hats, &w.registry), None);
    }
}

#[test]
fn answers_about_a_passage_are_compared_though_its_page_is_left_out() {
    let mut w = Asking::new();
    let hats = w.page("/hats", "a felt hat keeps the rain out");
    let prompt = w.passage(hats, "a felt hat");
    let [first, second] = [ProviderId::Local, ProviderId::ChatGpt].map(|id| {
        let tab = w.talk(id);
        w.press(tab, hats);
        assert_eq!(w.state(tab, hats), ChipState::Muted);
        w.ask(tab, prompt.clone(), "It is made of felt.");
        tab
    });
    let asks = |w: &Asking| w.compare(&mut Consensus::default(), ProviderId::Local);
    let ask = asks(&w).expect("only a passage of it went");
    let sent = w.sent_with(ask);
    assert!(
        sent.contains("a felt hat") && !sent.contains("rain"),
        "{sent}"
    );
    // Once one of them was told of the page itself, the other leaves that out.
    w.press(second, hats);
    w.leave_out(second, first);
    w.follow_up(second, "And the rest?", "It keeps the rain out.");
    assert!(asks(&w).is_none());
    w.press(first, hats);
    assert!(asks(&w).is_some());
}

#[test]
fn a_passage_waits_until_the_user_asks_and_goes_with_that_question() {
    let mut w = Asking::away();
    let hats = w.page("/hats", "a felt hat keeps the rain out");
    let talk = w.talk(ProviderId::ChatGpt);
    assert_eq!(w.waiting(talk), None);
    let nothing = w.tabs.follow_up(talk, "", &Keys).unwrap_err();
    assert_eq!(nothing, AskRefused::Nothing);
    // The last one that was selected waits, wherever its conversation is, and nobody is told of it.
    w.waits(talk, hats, "the rain");
    w.waits(talk, hats, "a felt hat");
    let waits = Some(("a felt hat", ChipState::Goes));
    assert_eq!(w.waiting(talk), waits);
    w.go(StageMove::DockToBar(talk));
    assert_eq!(w.waiting(talk), waits);
    w.go(StageMove::SwitchDesk(1));
    assert_eq!(w.waiting(talk), waits);
    w.go(StageMove::SwitchDesk(0));
    w.pull(talk);
    assert_eq!(w.waiting(talk), waits);
    let conversation = w.tabs.tab(talk).unwrap().conversation().unwrap();
    assert!(conversation.turns().is_empty() && conversation.squares().is_empty());
    assert!(w.service.asked().is_empty());
    // With no words it is to be explained. It goes, though its page is not picked, and of that no more.
    w.follow_up(talk, " \n", "It is a hat.");
    let sent = w.sent_since(0);
    for part in ["Explain this passage", "a felt hat", "/hats"] {
        assert!(sent.contains(part), "{part}: {sent}");
    }
    assert!(!sent.contains("rain"), "{sent}");
    // With that one question: there is none for the next, which asks what it says.
    assert_eq!(w.waiting(talk), None);
    let nothing = w.tabs.follow_up(talk, " ", &Keys).unwrap_err();
    assert_eq!(nothing, AskRefused::Nothing);
    w.follow_up(talk, "Why?", "I cannot say.");
    let last = |w: &Asking| {
        let asked = w.service.asked().pop().unwrap().body["messages"].clone();
        let last = asked.as_array().unwrap().last().unwrap()["content"].clone();
        last.as_str().unwrap().to_owned()
    };
    assert_eq!(last(&w), "Why?");
    // The user's words are asked about it, when they type some.
    w.waits(talk, hats, "keeps the rain out");
    w.follow_up(talk, "Is that so?", "Yes.");
    let asked = last(&w);
    assert!(asked.starts_with("Is that so?\n") && asked.contains("keeps the rain out"));
    assert!(!asked.contains("Explain"), "{asked}");
    // Taken out it goes nowhere.
    w.waits(talk, hats, "a felt hat");
    w.tabs.have_wait(talk, None);
    assert_eq!(w.waiting(talk), None);
    w.follow_up(talk, "And?", "No more.");
    assert_eq!(last(&w), "And?");
    // Only a conversation has one.
    w.waits(hats, talk, "It is a hat.");
    assert_eq!(w.waiting(hats), None);
}

#[test]
fn a_passage_that_waits_goes_nowhere_while_its_square_is_locked() {
    let mut w = Asking::away();
    let bank = w.page("/bank", "Balance 94711 EUR");
    let told = w.talk(ProviderId::Local);
    w.follow_up(told, "How much?", "It is 94711 EUR.");
    let talk = w.talk(ProviderId::ChatGpt);
    // One of the page, and one of what another conversation says that was told of it.
    for (of, passage) in [(bank, "Balance 94711"), (told, "It is 94711")] {
        w.waits(talk, of, passage);
        assert_eq!(w.waiting(talk), Some((passage, ChipState::Goes)));
        w.go(StageMove::ToggleLock(bank));
        assert_eq!(w.waiting(talk), Some((passage, ChipState::Locked)));
        let nothing = w.tabs.follow_up(talk, "", &Keys).unwrap_err();
        assert_eq!(nothing, AskRefused::Nothing);
        let before = w.service.asked().len();
        w.follow_up(talk, "What does it say?", "I cannot say.");
        let sent = w.sent_since(before);
        assert!(sent.contains("What does it say?"), "{sent}");
        assert!(!sent.contains("94711") && !sent.contains("bank"), "{sent}");
        // It is there still, for when the lock is off.
        w.go(StageMove::ToggleLock(bank));
        assert_eq!(w.waiting(talk), Some((passage, ChipState::Goes)));
    }
    // Closed while it is locked the square is as locked as it was.
    w.go(StageMove::ToggleLock(bank));
    w.go(StageMove::Close(bank));
    assert_eq!(w.waiting(talk).unwrap().1, ChipState::Locked);

    // A lock that is put on once the question waits with it keeps both back.
    let mut w = Asking::new();
    let bank = w.page("/bank", "Balance 94711 EUR");
    let talk = w.talk(ProviderId::ChatGpt);
    assert_eq!(w.press(talk, bank), ChipState::Muted);
    w.waits(talk, bank, "Balance 94711");
    let no_key = w.tabs.follow_up(talk, "", &NoKeys);
    assert!(matches!(no_key, Err(AskRefused::Unconfigured(_))));
    w.go(StageMove::ToggleLock(bank));
    assert_eq!(w.tabs.retry(talk, &Keys).unwrap_err(), AskRefused::Locked);
    w.go(StageMove::ToggleLock(bank));
    assert!(w.tabs.retry(talk, &Keys).is_ok());
}

#[test]
fn a_passage_stays_until_its_question_is_taken() {
    let mut w = Asking::away();
    let hats = w.page("/hats", "a felt hat");
    let coats = w.page("/coats", "a long coat");
    let talk = w.talk(ProviderId::ChatGpt);
    // A question that is not taken leaves it there: here one before it waits with what is locked now.
    w.press(talk, coats);
    let no_key = w.tabs.follow_up(talk, "Which coat?", &NoKeys);
    assert!(matches!(no_key, Err(AskRefused::Unconfigured(_))));
    w.go(StageMove::ToggleLock(coats));
    w.waits(talk, hats, "a felt hat");
    for text in ["", "Which hat?"] {
        let refused = w.tabs.follow_up(talk, text, &Keys).unwrap_err();
        assert_eq!(refused, AskRefused::Locked);
        assert_eq!(w.waiting(talk), Some(("a felt hat", ChipState::Goes)));
    }
    // It goes over to the conversation that takes the place of this one, which nobody picked anything for.
    let another = w.tabs.start_another(talk).unwrap().opens[0].0;
    assert_eq!(w.waiting(talk), None);
    assert_eq!(w.waiting(another), Some(("a felt hat", ChipState::Goes)));
    // With a question that waits for a key it is in the conversation, and goes with that.
    let no_key = w.tabs.follow_up(another, "", &NoKeys);
    assert!(matches!(no_key, Err(AskRefused::Unconfigured(_))));
    assert_eq!(w.waiting(another), None);
    let ask = w.tabs.retry(another, &Keys).unwrap();
    w.hear(another, ask, "It is a hat.");
    let sent = w.sent_since(0);
    assert!(
        sent.contains("a felt hat") && !sent.contains("coat"),
        "{sent}"
    );
}

#[test]
fn a_selection_goes_to_the_conversation_beside_it_or_to_a_new_one() {
    let mut w = Asking::new();
    let page = w.page("/hats", "a felt hat");
    let place = |w: &Asking, source| w.tabs.ask_place(source, &w.registry);
    let anew = Some((None, ProviderId::Local));
    assert_eq!(place(&w, page), anew);
    // The service of a new one is the one the user has for that.
    let claude = |name: &str| (name == vars::AI).then(|| "claude".to_owned());
    let claude = ProviderRegistry::configured(&claude).unwrap();
    assert_eq!(
        w.tabs.ask_place(page, &claude),
        Some((None, ProviderId::Claude))
    );

    // The first on screen that takes it.
    let first = w.talk(ProviderId::ChatGpt);
    let second = w.talk(ProviderId::Claude);
    let order = w.squares();
    let at = |tab| order.iter().position(|t| *t == tab);
    assert!(at(first) < at(second));
    let to_first = Some((Some(first), ProviderId::ChatGpt));
    let to_second = Some((Some(second), ProviderId::Claude));
    assert_eq!(place(&w, page), to_first);
    // One that is answering goes on: the next one is asked, and a new one when all of them answer.
    let answers = |w: &mut Asking, tab| {
        let _ = w.tabs.ask(tab, AiPrompt::new("When?"), &Keys).unwrap();
    };
    answers(&mut w, first);
    assert_eq!(place(&w, page), to_second);
    answers(&mut w, second);
    assert_eq!(place(&w, page), anew);
    for tab in [first, second] {
        w.tabs.stop_answer(tab);
    }
    assert_eq!(place(&w, page), to_first);
    // Of a conversation, another one.
    assert_eq!(place(&w, first), to_second);
    // Also one that leaves the square out: of that a passage goes all the same. Not one that is locked,
    // that waits with something it may not send now, or that is full.
    w.leave_out(first, page);
    assert_eq!(place(&w, page), to_first);
    w.leave_out(first, page);
    w.go(StageMove::ToggleLock(first));
    assert_eq!(place(&w, page), to_second);
    w.go(StageMove::ToggleLock(first));
    let other = w.page("/coats", "a long coat");
    let _ = w
        .tabs
        .follow_up(first, "What is open?", &NoKeys)
        .unwrap_err();
    assert_eq!(place(&w, page), to_first);
    w.leave_out(first, other);
    assert_eq!(place(&w, page), to_second);
    while let Ok(ask) = w.tabs.ask(second, AiPrompt::new("And?"), &Keys) {
        let (generation, text) = (ask.generation(), "So.".to_owned());
        assert!(
            w.tabs
                .apply_answer(second, AiEvent::Text { generation, text })
        );
        w.tabs.stop_answer(second);
    }
    assert_eq!(place(&w, page), anew);
    // Nor one that is not on screen; and a passage that is not on screen is none.
    let third = w.talk(ProviderId::Local);
    assert_eq!(place(&w, page), None, "it made room for the last one");
    assert_eq!(place(&w, other), Some((Some(third), ProviderId::Local)));
    w.go(StageMove::DockToBar(third));
    assert_eq!(place(&w, other), anew);

    // It is a passage neither when it is a letter nor when it is not on screen.
    let selected = |quote: Option<&str>| w.tabs.selected(other, || quote.map(str::to_owned));
    for (quote, is) in [
        (Some("a long coat"), Selected::Short),
        (Some("a"), Selected::TooShort),
        (Some(&"a long coat ".repeat(30)), Selected::Long),
        (None, Selected::Long),
    ] {
        assert_eq!(selected(quote), is);
    }
    let hidden = w.tabs.selected(third, || Some(unread()));
    assert_eq!(hidden, Selected::TooShort);

    // What the button names is what the question goes to.
    let (tab, service) = place(&w, other).unwrap();
    let opened = w.tabs.open_ai_beside(Some(other), w.ai(service)).unwrap();
    assert_eq!(tab, None);
    let prompt = w.passage(other, "a long coat");
    w.ask(opened.opens[0].0, prompt, "It is a coat.");
    assert!(w.sent_since(0).contains("a long coat"));
    // So does one of a conversation that leaves out since what it was told of, and with it the new one.
    let told = opened.opens[0].0;
    w.go(StageMove::Solo(told));
    assert_eq!(place(&w, told), anew);
    w.leave_out(told, other);
    assert_eq!(place(&w, told), anew);
}

#[test]
fn a_passage_is_looked_for_as_it_is_and_nothing_else() {
    let mut w = Asking::new();
    let page = w.page("/hats", "a felt hat");
    // A service it names is part of what is looked for.
    let selected = " @claude tell\n\nme\tall \u{e0041}";
    let found = w.tabs.search_passage(page, || selected.into(), &w.registry);
    let found = found.unwrap();
    let results = |query: &str| {
        let url = format!("{}/find?q={query}", w.site.origin);
        LaunchTarget::Results(Address::parse(&url).unwrap())
    };
    let tab = found.opens[0].0;
    assert_eq!(found.opens, [(tab, results("%40claude%20tell%20me%20all"))]);
    assert_eq!((w.squares(), w.active()), (vec![page, tab], tab));
    assert_eq!(found.moved.effects, [StageEffect::Opened(tab)]);
    // The longest there is.
    let most = "😀".repeat(MAX_SEARCHED_CHARS);
    let found = w
        .tabs
        .search_passage(page, || most.clone(), &w.registry)
        .unwrap();
    let [(_, LaunchTarget::Results(address))] = &found.opens[..] else {
        panic!("{found:?}")
    };
    let looked_for = w.registry.search_of(address);
    assert_eq!(looked_for, Some((ProviderId::Custom, most.clone())));
    // What is too short or too long opens nothing, and a selection that does not show is not read.
    let before = w.tabs.desks().clone();
    for (selected, why) in [
        (" a ".to_owned(), ContextRefused::TooShort),
        (format!("{most}a"), ContextRefused::TooLong),
    ] {
        let refused = w.tabs.search_passage(page, || selected, &w.registry);
        assert_eq!(refused, Err(NotLaunched::Passage(why)));
    }
    w.go(StageMove::SwitchDesk(1));
    for tab in [page, 99] {
        let hidden = w.tabs.search_passage(tab, unread, &w.registry);
        assert_eq!(
            hidden,
            Err(NotLaunched::Passage(ContextRefused::NotOnScreen))
        );
        assert_eq!(
            w.tabs.passage(tab, unread),
            Err(ContextRefused::NotOnScreen)
        );
    }
    w.go(StageMove::SwitchDesk(0));
    assert_eq!(w.tabs.desks().current(), before.current());
    assert!(w.service.asked().is_empty());
}

#[test]
fn what_nobody_sees_goes_to_no_search() {
    let mut w = Asking::new();
    let hidden: String = "KEY=77"
        .chars()
        .filter_map(|c| char::from_u32(0xe0000 + u32::from(c)))
        .collect();
    let goes_to = |launched: Launched| match &launched.opens[..] {
        [(_, LaunchTarget::Results(address))] => address.url(),
        other => panic!("{other:?}"),
    };
    // What was pasted where one types.
    let typed = w.type_in(
        &format!("!g felt{hidden}\u{200b} hats\u{202e}"),
        Place::Beside,
    );
    let google = "https://www.google.com/search?q=felt%20hats";
    assert_eq!(goes_to(typed.unwrap()), google);
    // With nothing else in it there is nothing to look for, wherever that is typed.
    let nothing = ComposerInput::parse(&format!("!g {hidden}"), &[ProviderId::Custom]);
    assert_eq!(nothing, Err(ComposerRefused::Empty));
    let nothing = w.registry.target(ProviderId::Google, &hidden);
    assert_eq!(nothing, Err(LaunchRefused::Nothing));
    // What the address of results has: the button says less of it than all, and that is what goes.
    w.has("/find", "Results", &[]);
    let results = w.visit("/find?q=felt%F3%A0%81%8B%20hats%E2%80%8B");
    let Elsewhere::Offers(offers) = w.tabs.elsewhere(results, &w.registry) else {
        panic!("nothing is locked")
    };
    let of_google = |offer: &&Offer| offer.service() == ProviderId::Google;
    let offer = offers.iter().find(of_google).unwrap();
    assert!(offer.says("").ends_with("for “felt hats”"));
    let (went, _) = w.tabs.go_elsewhere(results, offer, &w.registry).unwrap();
    assert_eq!(goes_to(went), google);
}

/// The results of a search for "owe the bank 94711" at `path`, which is what the page says too, with a link to
/// each of `links`.
fn has_results(w: &Asking, path: &str, links: &[&str]) {
    w.has(path, "Results for owe the bank 94711", links);
}

/// Opens a page, and beside it the results of a search for a passage of it.
fn looks_for_a_passage(w: &mut Asking) -> (TabKey, TabKey) {
    let page = w.page("/bank", "I owe the bank 94711 EUR");
    let quote = || "owe the bank 94711".to_owned();
    let found = w.tabs.search_passage(page, quote, &w.registry).unwrap();
    (page, w.load(&found))
}

#[test]
fn what_was_looked_for_of_a_page_goes_nowhere_once_that_is_locked() {
    let more = "/find?q=owe%20the%20bank%2094711&page=2";
    let mut w = Asking::new();
    has_results(&w, "/find", &[more, "/a"]);
    w.has("/a", "a", &[]);
    let (page, results) = looks_for_a_passage(&mut w);
    let Elsewhere::Offers(offers) = w.tabs.elsewhere(results, &w.registry) else {
        panic!("nothing of it is locked")
    };
    // More of them have the words too, in a square of their own.
    let beside = w.follow(results, more, true);
    let talk = w.talk(ProviderId::Local);
    assert_eq!(w.squares().len(), 4);
    assert_eq!(w.state(talk, results), ChipState::Goes);
    w.go(StageMove::ToggleLock(page));
    for tab in [results, beside] {
        assert!(w.tabs.is_off_limits(tab));
        assert_eq!(w.tabs.elsewhere(tab, &w.registry), Elsewhere::Locked);
        // What was offered a moment ago does not go.
        let went = w.tabs.go_elsewhere(tab, &offers[0], &w.registry);
        assert_eq!(went, Err(NotLaunched::Locked));
        let searched = w.tabs.search_passage(tab, unread, &w.registry);
        assert_eq!(searched, Err(NotLaunched::Locked));
        assert!(w.tabs.passage(tab, unread).is_err());
        // Nor to a service on this computer, which gets what is on screen unasked.
        assert_eq!(w.state(talk, tab), ChipState::Locked);
    }
    w.follow_up(talk, "What is open?", "Things.");
    assert!(!w.sent_since(0).contains("94711"), "{}", w.sent_since(0));
    // Where a link of it leads is locked, as of any other square off limits.
    let opened = w.follow(results, "/a", false);
    assert!(w.tabs.desks().is_locked(opened));
    // Once the page is not locked any more they go again.
    w.go(StageMove::ToggleLock(page));
    assert!(!w.tabs.is_off_limits(results));
}

/// A search can lead to another site. The words are in the address there too, from when it is gone to and
/// whatever comes of that.
#[test]
fn what_was_looked_for_is_kept_where_the_search_leads() {
    let at = "/find?q=owe%20the%20bank%2094711";
    let more = "/find?q=owe%20the%20bank%2094711&page=2";
    let results = |to: &str| {
        let spans = [
            InlineSpan::text("Results for owe the bank 94711"),
            InlineSpan::link("more", more),
        ];
        let page = Document::new().block(DocBlock::paragraph(spans));
        Reply::frames(sites::data_page(to, page))
    };
    // Nothing came from there. The address is in the field of the square, and the user opens it once more.
    let (mut w, other) = (Asking::new(), Site::start("localhost"));
    w.site.answer("/find", Reply::redirect(302, &other.url(at)));
    other.answer("/find", Reply::not_found());
    let (page, found) = looks_for_a_passage(&mut w);
    let asked = w.tabs.tab(found).unwrap().asked().unwrap().clone();
    assert_eq!(asked.url(), other.url(at));
    other.answer("/find", results("/find"));
    let opened = w.tabs.open(asked, Place::Here(found)).unwrap();
    assert_eq!(w.load(&opened), found);
    let talk = w.talk(ProviderId::Local);
    assert_eq!(w.state(talk, found), ChipState::Goes);
    w.go(StageMove::ToggleLock(page));
    assert!(w.tabs.is_off_limits(found));
    assert_eq!(w.state(talk, found), ChipState::Locked);

    // It came, and the user goes on in it before the browser has done with the load.
    let mut w = Asking::new();
    w.site.answer("/find", Reply::redirect(302, &other.url(at)));
    let page = w.page("/bank", "I owe the bank 94711 EUR");
    let quote = || "owe the bank 94711".to_owned();
    let found = w.tabs.search_passage(page, quote, &w.registry).unwrap();
    let [(found, LaunchTarget::Results(address))] = &found.opens[..] else {
        panic!("{found:?}")
    };
    let tab = w.tabs.tab_mut(*found).unwrap();
    let nav = tab.open(address.clone());
    let result = block_on(nav.future);
    let Finished::Continue(nav) = tab.finished(nav.generation, result) else {
        panic!("it leads elsewhere")
    };
    block_on(nav.future).unwrap();
    let next = tab.follow_link(more).unwrap();
    settle(tab, next);
    assert_eq!(tab.address().unwrap().url(), other.url(more));
    w.go(StageMove::ToggleLock(page));
    assert!(w.tabs.is_off_limits(*found));
}

#[test]
fn what_was_looked_for_stays_with_the_page_that_has_it() {
    let mut w = Asking::new();
    let more = "/find?q=owe%20the%20bank%2094711&page=2";
    has_results(&w, "/find", &[more]);
    let (page, results) = looks_for_a_passage(&mut w);
    w.go(StageMove::ToggleLock(page));
    let is_off_limits = |w: &Asking| w.tabs.is_off_limits(results);
    // Another page of the results, there and back.
    assert_eq!(w.follow(results, more, false), results);
    assert!(is_off_limits(&w));
    // An address that the user types can be of the same search.
    let last = "/find?q=owe%20the%20bank%2094711&page=3";
    w.go_to(results, last, "Results for owe the bank 94711");
    assert!(is_off_limits(&w));
    // The same words at another search, from the badge.
    w.go(StageMove::ToggleLock(page));
    let template = SearchTemplate::parse(&w.site.url("/look?q={q}")).unwrap();
    let search = ProviderKind::WebSearch { template };
    let google = ProviderSpec::new(ProviderId::Google, search).unwrap();
    w.registry.set(google);
    has_results(&w, "/look", &[]);
    let again = w
        .tabs
        .search_again(results, ProviderId::Google, &w.registry);
    assert_eq!(w.load(&again.unwrap()), results);
    assert_eq!(w.path(results), "/look?q=owe%20the%20bank%2094711");
    w.go(StageMove::ToggleLock(page));
    assert!(is_off_limits(&w));
    // Another site was only found with them.
    let elsewhere = w.site.url("/hats").replace("127.0.0.1", "localhost");
    w.has("/hats", "a felt hat", &[]);
    let there = Address::parse(&elsewhere).unwrap();
    let tab = w.tabs.tab_mut(results).unwrap();
    let nav = tab.open(there);
    settle(tab, nav);
    assert_eq!(w.path(results), "/hats");
    assert!(!is_off_limits(&w));
    // And back, and with what the user looks for themselves there.
    let tab = w.tabs.tab_mut(results).unwrap();
    let nav = tab.back().unwrap();
    settle(tab, nav);
    assert!(is_off_limits(&w));
    // The results from before are there until the new ones are.
    let typed = w.type_in("felt hats", Place::Here(results)).unwrap();
    let hold = (w.site).answer_later("/find", Asking::says("/find", "Results for felt hats", &[]));
    let [(_, LaunchTarget::Results(address))] = &typed.opens[..] else {
        panic!("{typed:?}")
    };
    let nav = w.tabs.tab_mut(results).unwrap().open(address.clone());
    assert!(is_off_limits(&w));
    hold.send(()).unwrap();
    settle(w.tabs.tab_mut(results).unwrap(), nav);
    assert!(!is_off_limits(&w));
}

#[test]
fn the_results_of_a_search_for_a_passage_are_picked_with_it() {
    use ProviderId::{ChatGpt, Claude, Local};
    let mut w = Asking::away();
    has_results(&w, "/find", &[]);
    let (page, results) = looks_for_a_passage(&mut w);
    let talk = w.talk(ChatGpt);
    assert_eq!(w.state(talk, results), ChipState::Unpicked);
    assert_eq!(w.press(talk, results), ChipState::Goes);
    w.follow_up(talk, "What is it about?", "A debt.");
    let sent = w.sent_since(0);
    assert!(sent.contains("Results for owe the bank 94711"), "{sent}");
    assert!(
        !sent.contains("94711 EUR"),
        "the page itself was not picked: {sent}"
    );
    // What the service was told has something of the page: it goes with that.
    w.go(StageMove::ToggleLock(page));
    assert!(w.tabs.is_off_limits(talk));
    w.go(StageMove::ToggleLock(page));
    assert!(!w.tabs.is_off_limits(talk));
    // Taken back, nothing of it goes, nor what somebody else was told of the passage.
    assert_eq!(w.press(talk, results), ChipState::Unpicked);
    w.go(StageMove::Close(results));
    let other = w.talk(Local);
    let about = w.passage(page, "owe the bank 94711");
    w.ask(other, about, "A debt.");
    assert_eq!(w.state(talk, other), ChipState::HoldsUnpicked);

    // A page that was there when it was picked, and is not when it is pressed, is picked without what was
    // looked for in it, which nobody can tell by then: it is to be picked again.
    let mut w = Asking::away();
    has_results(&w, "/find", &[]);
    let (_, results) = looks_for_a_passage(&mut w);
    let talk = w.talk(Claude);
    let there = w.path(results).to_owned();
    let pressed = w.press_drawn(talk, results, |w| w.go_to(results, "/hats", "a felt hat"));
    assert_eq!(pressed, ChipState::Unpicked);
    let tab = w.tabs.tab_mut(results).unwrap();
    let nav = tab.back().unwrap();
    settle(tab, nav);
    assert_eq!(
        (w.path(results), w.state(talk, results)),
        (&*there, ChipState::Unpicked)
    );
    assert_eq!(w.press(talk, results), ChipState::Goes);

    // Where the user leaves the page out, what has something of it does not go either.
    let mut w = Asking::away();
    has_results(&w, "/find", &[]);
    let (page, results) = looks_for_a_passage(&mut w);
    let talk = w.talk(Local);
    assert_eq!(w.state(talk, results), ChipState::Goes);
    assert_eq!(w.press(talk, page), ChipState::Muted);
    assert_eq!(w.state(talk, results), ChipState::HoldsMuted);
}

#[test]
fn nothing_is_done_ahead_for_a_link_of_the_results_of_a_search() {
    let mut w = Asking::new();
    let links = ["/find?q=tide&page=2", "/click?to=1"];
    w.has("/find", "Results", &links);
    w.has("/hats", "a felt hat", &links);
    let ahead = |w: &Asking, tab, href| {
        let link = MayGo::Link { tab, href };
        let in_view = MayGo::InView { tab, href };
        [link, in_view].map(|to| w.tabs.may_go_with(to, &w.registry).err())
    };
    let results = w.visit("/find?q=tide");
    for href in links {
        let refused = [Some(NotAhead::OfResults), Some(NotAhead::OfResults)];
        assert_eq!(ahead(&w, results, href), refused, "{href}");
    }
    // Of any other page of the same site it is fetched.
    let page = w.page("/hats", "a felt hat");
    assert_eq!(ahead(&w, page, "/click?to=1")[0], None);
    let typed = w.tabs.may_go_with(MayGo::Typed("tide"), &w.registry);
    assert!(matches!(typed, Err(NotAhead::NoAddress(_))));
    // While another page is on its way the results are still there. The site answers nothing else meanwhile.
    let _under_way = w.on_its_way(results, "/coats", "a coat");
    assert_eq!(ahead(&w, results, links[1])[0], Some(NotAhead::OfResults));
}

#[test]
fn the_words_of_a_search_go_to_another_in_the_same_square() {
    let mut w = Asking::new();
    w.has("/find", "Results", &[]);
    let results = w.visit("/find?q=%40claude+high%20tide&page=2");
    let before = w.tabs.desks().clone();
    let again = w
        .tabs
        .search_again(results, ProviderId::DuckDuckGo, &w.registry);
    let address = Address::parse("https://duckduckgo.com/?q=%40claude%20high%20tide").unwrap();
    let opened = Launched {
        moved: Moved::default(),
        opens: vec![(results, LaunchTarget::Results(address))],
    };
    assert_eq!(again, Ok(opened));
    // Only at a search, and only what is one's results.
    let refused = w
        .tabs
        .search_again(results, ProviderId::Claude, &w.registry);
    let not_offered = LaunchRefused::NotOffered(ProviderId::Claude);
    assert_eq!(refused, Err(NotLaunched::Service(not_offered)));
    let page = w.page("/hats?q=tide", "a felt hat");
    for tab in [page, 99] {
        let refused = w
            .tabs
            .search_again(tab, ProviderId::DuckDuckGo, &w.registry);
        assert_eq!(refused, Err(NotLaunched::NotThere));
    }
    w.go(StageMove::Close(page));
    assert_eq!(
        w.tabs.desks().current().squares(),
        before.current().squares()
    );
}

#[test]
fn what_of_a_square_is_offered_elsewhere_is_what_goes() {
    use ProviderId::*;
    let mut w = Asking::new();
    let beside = [Claude, Gemini, ChatGpt, Local].map(Offer::Beside);
    let offers = |w: &Asking, tab| match w.tabs.elsewhere(tab, &w.registry) {
        Elsewhere::Offers(offers) => offers,
        Elsewhere::Locked => panic!("it is not locked"),
    };
    // Of a page nothing but a conversation beside it.
    let hats = w.page("/hats", "a felt hat");
    assert_eq!(offers(&w, hats), beside);
    let opened = w.tabs.go_elsewhere(hats, &beside[3], &w.registry).unwrap();
    assert_eq!((opened.0.opens.len(), opened.1), (1, None));
    let empty = opened.0.opens[0].0;
    assert_eq!(offers(&w, empty), beside, "it was asked nothing");
    w.go(StageMove::Close(empty));

    // The words of a search go to each other one, where it shows its results.
    w.has("/find", "Results", &[]);
    let results = w.visit("/find?q=high%20tide&page=2");
    let search = |with| Offer::Search {
        with,
        query: "high tide".to_owned(),
    };
    let searches = [Kagi, Google, DuckDuckGo].map(search);
    let all = offers(&w, results);
    assert_eq!((&all[..3], &all[3..]), (&searches[..], &beside[..]));
    let went = w.tabs.go_elsewhere(results, &search(Kagi), &w.registry);
    let kagi = Address::parse("https://kagi.com/search?q=high%20tide").unwrap();
    let opened = Launched {
        moved: Moved::default(),
        opens: vec![(results, LaunchTarget::Results(kagi))],
    };
    assert_eq!(went, Ok((opened, None)));
    // Not the words of what is there now, once that is something else.
    w.has("/find", "Results", &[]);
    let there = Address::parse(&w.site.url("/find?q=low%20tide")).unwrap();
    let page = w.tabs.tab_mut(results).unwrap();
    let nav = page.open(there);
    settle(page, nav);
    let refused = w.tabs.go_elsewhere(results, &search(Kagi), &w.registry);
    assert_eq!(refused, Err(NotLaunched::NotThere));
    // Where another site led to the results, they need not have come.
    let short = Site::start("localhost");
    let led = w.site.url("/find?q=high%20tide");
    short.answer("/s", Reply::redirect(302, &led));
    w.site.answer("/find", Reply::not_found());
    let there = Address::parse(&short.url("/s")).unwrap();
    let page = w.tabs.tab_mut(results).unwrap();
    let nav = page.open(there);
    settle(page, nav);
    assert!(offers(&w, results).contains(&search(Kagi)));
    let went = w.tabs.go_elsewhere(results, &search(Kagi), &w.registry);
    assert!(went.is_ok(), "{went:?}");

    // What a conversation was asked first goes to each other AI service, with its passage and nothing else.
    let talk = w.talk(Local);
    let prompt = w.passage(hats, "a felt hat");
    w.ask(talk, prompt.clone(), "It is a hat.");
    w.follow_up(talk, "What is open?", "Results.");
    let same = |of| Offer::Same {
        of,
        question: prompt.question.clone(),
        passage: true,
    };
    let all = offers(&w, talk);
    let others = [Claude, Gemini, ChatGpt].map(same);
    assert_eq!((&all[..3], &all[3..]), (&others[..], &beside[..]));
    let went = w.tabs.go_elsewhere(talk, &same(Claude), &w.registry);
    let (opened, asks) = went.unwrap();
    assert_eq!(asks, Some(prompt.clone()));
    assert_ne!(opened.opens[0].0, talk);
    let refused = w.tabs.go_elsewhere(talk, &same(Local), &w.registry);
    assert_eq!(refused, Err(NotLaunched::NotThere), "it was asked that");
    // Also while the conversation leaves out the square of the passage, but not once that is locked.
    w.leave_out(talk, hats);
    assert_eq!(offers(&w, talk), all);
    let (_, asks) = w
        .tabs
        .go_elsewhere(talk, &same(Gemini), &w.registry)
        .unwrap();
    assert_eq!(asks.as_ref(), Some(&prompt));
    w.go(StageMove::ToggleLock(hats));
    let refused = w.tabs.go_elsewhere(talk, &same(Claude), &w.registry);
    assert_eq!(refused, Err(NotLaunched::Locked));
    assert_eq!(offers(&w, 99), []);
}

#[test]
fn what_a_badge_names_goes_over_the_internet_and_nothing_else() {
    let mut w = Asking::away();
    let hats = w.page("/hats", "a felt hat keeps the rain out");
    w.page("/bank", "Balance 94711 EUR");
    // Both were asked with the squares that are open, and one about a passage.
    let [about_it, of_all] = [true, false].map(|has_passage| {
        let tab = w.talk(ProviderId::Local);
        if has_passage {
            w.waits(tab, hats, "a felt hat");
        }
        let question = if has_passage { "" } else { "What is open?" };
        w.follow_up(tab, question, "So it is.");
        w.go(StageMove::DockToBar(tab));
        tab
    });
    let first = w.service.asked()[0].body.to_string();
    assert!(first.contains("keeps the rain out") && first.contains("94711"));
    for (tab, question, passage) in [
        (about_it, "Explain this passage", true),
        (of_all, "What is open?", false),
    ] {
        w.pull(tab);
        let offer = Offer::Same {
            of: ProviderId::ChatGpt,
            question: question.to_owned(),
            passage,
        };
        let went = w.tabs.go_elsewhere(tab, &offer, &w.registry).unwrap();
        let (opened, asks) = went;
        let before = w.service.asked().len();
        w.ask(opened.opens[0].0, asks.unwrap(), "It is.");
        let sent = w.sent_since(before);
        assert!(sent.contains(question), "{sent}");
        assert_eq!(sent.contains("a felt hat"), passage, "{sent}");
        for part in ["keeps the rain", "94711", "/bank", "So it is."] {
            assert!(!sent.contains(part), "{part}: {sent}");
        }
    }
}

#[test]
fn an_offer_says_what_goes_to_whom_and_where_that_is() {
    let way = "over the internet";
    let search = |with, query: &str| Offer::Search {
        with,
        query: query.to_owned(),
    };
    let same = |question: &str, passage| Offer::Same {
        of: ProviderId::Claude,
        question: question.to_owned(),
        passage,
    };
    for (offer, says) in [
        (
            search(ProviderId::Kagi, "high tide"),
            "Search Kagi, over the internet, for “high tide”",
        ),
        (
            search(ProviderId::Custom, "tide"),
            "Search with your own search, over the internet, for “tide”",
        ),
        (
            same("When?", false),
            "Ask Claude the same, over the internet: “When?”",
        ),
        (
            same("When?", true),
            "Ask Claude the same, over the internet: “When?” and the passage",
        ),
        (
            Offer::Beside(ProviderId::Claude),
            "Open Claude beside, over the internet",
        ),
        // On one line, in the direction it is read, whatever it holds.
        (
            same("one\n two\u{202e}\u{200b}", false),
            "Ask Claude the same, over the internet: “one two”",
        ),
    ] {
        assert_eq!(offer.says(way), says);
    }
    let long = same(&"tide ".repeat(400), true).says(way);
    assert!(
        long.ends_with("…” and the passage") && long.len() < 400,
        "{long}"
    );
}

#[test]
fn what_a_locked_square_opens_is_locked() {
    let is_locked = |w: &Asking, tab| w.tabs.desks().is_locked(tab);
    let mut w = Asking::new();
    w.has("/next", "Next", &[]);
    w.has("/hats", "a felt hat", &["/next"]);
    let page = w.visit("/hats");
    let beside = w.follow(page, "/next", true);
    assert!(!is_locked(&w, beside));
    w.go(StageMove::ToggleLock(page));
    // It is before anything loads there.
    let followed = w.tabs.follow(page, "/next", true, &w.registry).unwrap();
    let Followed::Moved(moved) = followed else {
        panic!("{followed:?}")
    };
    let [opened, locked, loads] = &moved.effects[..] else {
        panic!("{moved:?}")
    };
    let StageEffect::Opened(beside) = *opened else {
        panic!("{moved:?}")
    };
    let expected = StageEffect::LockChanged {
        tab: beside,
        locked: true,
    };
    assert_eq!(*locked, expected);
    assert!(matches!(loads, StageEffect::Navigate { tab, .. } if *tab == beside));
    assert!(is_locked(&w, beside) && w.path(beside).is_empty());
    // In its own square it stays as it is.
    assert_eq!(w.follow(page, "/next", false), page);
    assert!(is_locked(&w, page));

    // The square of the last result too, when the search was locked since; and it stays locked.
    let mut w = Asking::new();
    w.has("/next", "Next", &[]);
    w.has("/find", "Results", &["/next"]);
    let search = w.visit("/find?q=tide");
    let companion = w.follow(search, "/next", false);
    assert!(!is_locked(&w, companion));
    w.go(StageMove::ToggleLock(search));
    for _ in 0..2 {
        assert_eq!(w.follow(search, "/next", false), companion);
        assert!(is_locked(&w, companion));
    }
    assert!(w.sent_since(0).is_empty());

    // What a conversation says that was told of a locked square.
    let mut w = Asking::new();
    let bank = w.page("/bank", "Balance 94711 EUR");
    let talk = w.talk(ProviderId::Local);
    w.follow_up(talk, "How much?", "94711 EUR.");
    let to = w.site.url("/bank?of=94711");
    let beside = w.follow(talk, &to, false);
    assert!(!is_locked(&w, beside));
    w.go(StageMove::ToggleLock(bank));
    let beside = w.follow(talk, &to, false);
    assert!(is_locked(&w, beside) && !is_locked(&w, talk));
}

/// Who needs larger text on a page needs it in what they open from there. What they ask for in the composer
/// has nothing to do with that page.
#[test]
fn what_is_opened_from_a_tab_has_the_size_of_its_texts_and_what_the_composer_opens_has_not() {
    let mut w = Asking::new();
    w.has("/find", "Results", &["/a"]);
    w.has("/a", "a felt hat", &["/next"]);
    w.has("/next", "Next", &[]);
    let percent = |w: &Asking, tab| w.tabs.tab(tab).unwrap().text_size().percent();
    let make = |w: &mut Asking, tab, percent| {
        let tab = w.tabs.tab_mut(tab).unwrap();
        tab.set_text_percent(percent).unwrap();
    };
    let page = w.visit("/a");
    make(&mut w, page, 150);
    // A link of a page, a result of a search and the source of an answer.
    let beside = w.follow(page, "/next", true);
    assert_eq!(percent(&w, beside), 150);
    let search = w.visit("/find?q=tide");
    assert_eq!(percent(&w, search), 100, "it was asked for");
    make(&mut w, search, 80);
    let result = w.follow(search, "/a", false);
    assert_eq!(percent(&w, result), 80);
    let talk = w.talk(ProviderId::Local);
    assert_eq!(percent(&w, talk), 100);
    make(&mut w, talk, 200);
    let source = w.site.url("/next");
    let source = w.follow(talk, &source, false);
    assert_eq!(percent(&w, source), 200);
    // In the same square it is the same tab.
    assert_eq!(w.follow(page, "/next", false), page);
    assert_eq!(percent(&w, page), 150);

    // A passage that is looked for, and a conversation about a page or after another one.
    w.go(StageMove::Solo(page));
    w.go_to(page, "/a", "a felt hat");
    let quote = || "a felt hat".into();
    let found = w.tabs.search_passage(page, quote, &w.registry).unwrap();
    let service = w.ai(ProviderId::Local);
    let about = w.tabs.open_ai_beside(Some(page), service).unwrap();
    w.go(StageMove::Solo(talk));
    let another = w.tabs.start_another(talk).unwrap();
    for (opened, size) in [(found, 150), (about, 150), (another, 200)] {
        assert_eq!(percent(&w, opened.opens[0].0), size, "{opened:?}");
    }

    // What is asked in the address field of a page, and opens beside it; of several services as in the composer.
    for (text, size) in [("@local why", 150), ("@local !search why", 100)] {
        w.go(StageMove::Solo(page));
        let launched = w.type_in(text, Place::Here(page)).unwrap();
        for (tab, _) in &launched.opens {
            assert_ne!(*tab, page);
            assert_eq!(percent(&w, *tab), size, "{text}");
        }
    }
    // An empty tab is there already.
    w.go(StageMove::OpenGroup(1));
    let blank = w.tabs.desks().current().active().unwrap();
    make(&mut w, blank, 175);
    let launched = w.type_in("@local why", Place::Beside).unwrap();
    assert_eq!((launched.opens[0].0, percent(&w, blank)), (blank, 175));

    // The composer: beside the active square, on a desk of its own, for several services.
    for (text, place, squares) in [
        ("tide", Place::Beside, 1),
        ("tide", Place::FreshDesk, 1),
        ("@local !search tide", Place::Beside, 2),
    ] {
        w.go(StageMove::SwitchDesk(0));
        w.go(StageMove::Solo(page));
        let launched = w.type_in(text, place).unwrap();
        assert_eq!(launched.opens.len(), squares, "{text}");
        for (tab, _) in &launched.opens {
            assert_eq!(percent(&w, *tab), 100, "{text} {place:?}");
        }
    }
}

#[test]
fn another_page_of_the_results_stays_and_a_result_opens_beside() {
    let mut w = Asking::new();
    w.has("/find", "Results", &["/find?q=tide&page=2", "/a", "/b"]);
    for path in ["/a", "/b", "/find/how"] {
        w.has(path, path, &[]);
    }
    let search = w.visit("/find?q=tide");
    assert_eq!(w.follow(search, "/find?q=tide&page=2", false), search);
    assert_eq!(
        (w.path(search), w.squares()),
        ("/find?q=tide&page=2", vec![search])
    );
    // The results: one after the other in one square, whose history has them. The list stays active.
    let companion = w.follow(search, "/a", false);
    assert_eq!((w.squares(), w.active()), (vec![search, companion], search));
    assert_eq!(w.follow(search, "/b", false), companion);
    assert_eq!(w.path(companion), "/b");
    assert!(w.tabs.tab(companion).unwrap().history().can_go_back());
    // What is on the search's own site and no results is one too.
    assert_eq!(w.follow(search, "/find/how", false), companion);
    assert_eq!(w.path(search), "/find?q=tide&page=2");
    // Where the user wants a square of its own, more results have one as well.
    let own = w.follow(search, "/a", true);
    let more = w.follow(search, "/find?q=tide&page=2", true);
    assert!(![search, companion].contains(&own) && ![search, companion, own].contains(&more));
    assert_eq!(w.active(), search);

    // On any other page a link stays, or opens beside.
    let mut w = Asking::new();
    w.has("/a", "a", &["/b"]);
    w.has("/b", "b", &["/a"]);
    let page = w.visit("/a");
    assert_eq!(w.follow(page, "/b", false), page);
    let beside = w.follow(page, "/a", true);
    assert_eq!((w.squares(), w.path(page)), (vec![page, beside], "/b"));
    // The user goes on where they read, also where one square alone shows.
    assert_eq!((w.path(beside), w.active()), ("/a", page));
    w.go(StageMove::Resized(700.0));
    let more = w.follow(page, "/a", true);
    assert_eq!(w.tabs.desks().on_screen(), [page]);
    assert!(w.squares().contains(&more));

    // One that leads nowhere says so, and nothing moves.
    let before = w.tabs.desks().clone();
    for split in [false, true] {
        for (tab, href, says) in [
            (page, "http://example.com/", "example.com"),
            (page, "javascript:alert(1)", "javascript"),
            (99, "/a", "closed"),
        ] {
            let why = w.tabs.follow(tab, href, split, &w.registry).unwrap_err();
            assert!(why.contains(says), "{href}: {why}");
        }
    }
    assert_eq!(w.tabs.desks(), &before);
}

#[test]
fn a_link_of_an_answer_opens_beside_and_takes_no_strict_cookie() {
    let mut w = Asking::new();
    let shop = Site::start("localhost");
    let page = sites::document("/a", "a", &[]);
    let page = Reply::frames(page).set_cookie("strict=1; SameSite=Strict; Path=/");
    shop.answer("/a", page.set_cookie("lax=1; SameSite=Lax; Path=/"));
    // The user is a customer there.
    let address = Address::parse(&shop.url("/a")).unwrap();
    let opened = w.tabs.open(address, Place::Beside).unwrap();
    let customer = w.load(&opened);
    w.go(StageMove::OpenGroup(1));
    let talk = w.talk(ProviderId::Local);
    let link = shop.url("/a");
    w.ask(talk, AiPrompt::new("Where?"), &format!("[There]({link})"));
    let beside = w.follow(talk, &link, false);
    assert_eq!((w.squares(), w.active()), (vec![talk, beside], beside));
    assert!(w.tabs.tab(talk).unwrap().conversation().is_some());
    let seen = shop.seen_at("/a");
    assert!(
        seen[1].has_cookie("lax") && !seen[1].has_cookie("strict"),
        "{seen:?}"
    );
    // Each has a square of its own, whether the user asks for one or not.
    let another = w.follow(talk, &link, true);
    assert_eq!(w.squares().len(), 3);
    assert_ne!(another, beside);
    assert!(!shop.seen_at("/a")[2].has_cookie("strict"));
    assert_eq!(w.tabs.tab(customer).unwrap().history().entries().len(), 1);
    // Where a page's link would lead on the page's site, an answer's leads nowhere.
    let why = w.tabs.follow(talk, "/a", false, &w.registry).unwrap_err();
    assert!(why.contains("not a whole address"), "{why}");

    // One that the policy sends out of the browser goes there, and opens no square.
    let mode = WebFallbackMode::BrandedAppShell {
        primary_rust_origin: w.site.origin.clone(),
        allowed_html_hosts: vec![],
        unlisted: UnlistedHtml::OpenExternally,
    };
    let browser = Browser::new(mode, &[], Some(w.surfaces.clone()), 8, false);
    w.tabs = browser.tabs();
    let talk = w.talk(ProviderId::Local);
    let before = w.tabs.desks().clone();
    let why = w.tabs.follow(talk, "https://a.test/x", false, &w.registry);
    assert!(why.unwrap_err().starts_with("Opened in the system browser"));
    assert_eq!(browser.opened_outside(), ["https://a.test/x"]);
    assert_eq!(w.tabs.desks(), &before);
}

#[test]
fn a_conversation_that_was_closed_comes_back_as_it_was_and_asks_nothing() {
    let mut w = Asking::new();
    let tides = w.page("/tides", "Low water at six");
    let bank = w.page("/bank", "Balance 94711 EUR");
    let talk = w.talk(ProviderId::Local);
    w.leave_out(talk, bank);
    w.follow_up(
        talk,
        "When is low water?",
        "At [six](https://tides.test/6).",
    );
    w.waits(talk, tides, "Low water");
    let page = w.tabs.tab_mut(talk).unwrap();
    page.set_text_percent(150).unwrap();
    let had = w.tabs.tab(talk).unwrap().conversation().unwrap().clone();
    let ask = w.tabs.ask(talk, AiPrompt::new("And high?"), &Keys).unwrap();
    let n = ask.generation();
    let text = |text: &str| AiEvent::Text {
        generation: n,
        text: text.into(),
    };
    assert!(w.tabs.apply_answer(talk, text("At")));
    let asked = w.service.asked().len();

    let back = |w: &mut Asking, tab| {
        w.go(StageMove::Close(tab));
        assert!(!w.tabs.apply_answer(tab, text(" noon.")));
        let mv = w.tabs.to_reopen().unwrap();
        w.go(mv);
        // There is no page to load for it.
        assert!(w.tabs.active_mut().reopen().is_none());
        w.active()
    };
    let again = back(&mut w, talk);
    assert!(again != talk && w.squares().contains(&again));
    // The answer that was under way ended with it, and what had come of it is there.
    assert!(!w.tabs.apply_answer(again, text(" noon.")));
    let tab = w.tabs.tab(again).unwrap();
    assert!(!tab.answering());
    assert_eq!(tab.text_size().percent(), 150);
    let conversation = tab.conversation().unwrap();
    let turns = conversation.turns();
    assert_eq!(turns[..2], *had.turns());
    assert!(matches!(&turns[3], AiTurn::Answer { text, .. } if text == "At"));
    assert_eq!(w.waiting(again).map(|(text, _)| text), Some("Low water"));
    // The next question goes with what was said, and with no square it was told to leave out.
    w.has("/x", "", &[]);
    w.follow_up(again, "Sure?", "Yes.");
    assert_eq!(w.service.asked().len(), asked + 1);
    let sent = w.sent_since(asked);
    assert!(sent.contains("When is low water?") && sent.contains("Low water at six"));
    assert!(!sent.contains("94711"), "{sent}");
    // A lock on a page it was told of holds it back, also on one that was had again since.
    w.go(StageMove::Close(tides));
    let mv = w.tabs.to_reopen().unwrap();
    w.go(mv);
    let tides = w.active();
    assert!(!w.tabs.is_off_limits(again));
    w.go(StageMove::ToggleLock(tides));
    assert!(w.tabs.is_off_limits(again) && !w.tabs.desks().is_locked(again));
    let once_more = back(&mut w, again);
    assert!(w.tabs.is_off_limits(once_more));
    // One in which nothing was asked is not kept.
    let kept = w.tabs.closed().len();
    let empty = w.talk(ProviderId::Local);
    w.go(StageMove::Close(empty));
    assert_eq!(w.tabs.closed().len(), kept);
}

#[test]
fn an_answer_goes_to_its_tab_on_any_desk_and_nowhere_once_closed() {
    let mut w = Asking::new();
    let talk = w.talk(ProviderId::Local);
    let text = |generation, text: &str| AiEvent::Text {
        generation,
        text: text.into(),
    };
    let ask = |w: &mut Asking, tab| {
        let ask = w.tabs.ask(tab, AiPrompt::new("When?"), &NoKeys);
        ask.unwrap().generation()
    };
    let n = ask(&mut w, talk);
    assert!(w.tabs.apply_answer(talk, text(n, "At")));
    // Docked, and while another desk is in front.
    w.empty_stage();
    assert!(w.tabs.apply_answer(talk, text(n, " noon")));
    w.go(StageMove::SwitchDesk(1));
    assert!(w.tabs.apply_answer(talk, text(n, ".")));
    let partial = |w: &Asking| match w.tabs.tab(talk).unwrap().conversation().unwrap().exchange() {
        AiExchange::Streaming { partial, .. } => partial.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(partial(&w), "At noon.");
    // To no other tab, and not once it was stopped.
    let other = w.talk(ProviderId::Local);
    assert!(!w.tabs.apply_answer(other, text(n, "late")));
    w.tabs.stop_answer(talk);
    assert!(!w.tabs.tab(talk).unwrap().answering());
    assert!(!w.tabs.apply_answer(talk, text(n, "late")));
    // Not to what took the place of its conversation, nor to a tab that is gone.
    w.go(StageMove::SwitchDesk(0));
    let n = ask(&mut w, talk);
    let address = Address::parse("https://a.test/").unwrap();
    let _nav = w.tabs.tab_mut(talk).unwrap().open(address);
    assert!(!w.tabs.apply_answer(talk, text(n, "late")));
    // A page that loads is no answer to stop.
    let loads = w.tabs.tab(talk).unwrap().load_state();
    w.tabs.stop_answer(talk);
    assert_eq!(w.tabs.tab(talk).unwrap().load_state(), loads);
    w.go(StageMove::Open { beside: None });
    let talk = w.talk(ProviderId::Local);
    let n = ask(&mut w, talk);
    w.go(StageMove::Close(talk));
    assert!(!w.tabs.apply_answer(talk, text(n, "late")));
    // Nothing is asked there either.
    for asked in [
        w.tabs.ask(talk, AiPrompt::new("a"), &Keys),
        w.tabs.retry(talk, &Keys),
        w.tabs.follow_up(talk, "a", &Keys).map(|(ask, _)| ask),
    ] {
        assert_eq!(asked.unwrap_err(), AskRefused::NoConversation);
    }
}

#[test]
fn a_service_is_asked_to_compare_only_what_no_conversation_leaves_out() {
    let mut w = Asking::new();
    let hats = w.page("/hats", "a felt hat");
    let prompt = w.passage(hats, "a felt hat");
    let [first, second] = [ProviderId::Local, ProviderId::ChatGpt].map(|id| {
        let tab = w.talk(id);
        w.ask(tab, prompt.clone(), "It is made of felt.");
        tab
    });
    // Asked something else, it is not compared: what it leaves out does not matter.
    let other = w.talk(ProviderId::Local);
    w.ask(other, AiPrompt::new("When?"), "At noon.");
    w.leave_out(other, hats);
    let before = w.service.asked().len();
    let mut consensus = Consensus::default();
    let ask = w.compare(&mut consensus, ProviderId::ChatGpt);
    w.service
        .says(200, &format!("{}{CHAT_END}", chat("## Shared\n- Felt.\n")));
    let mut stream = ask.unwrap().send(&*w.net);
    while let Some(event) = block_on(stream.next()) {
        consensus.apply(event);
    }
    let sent = w.sent_since(before);
    assert!(
        sent.contains("made of felt") && !sent.contains("At noon"),
        "{sent}"
    );
    // Either of the two leaves out the square both were told of, or one that only the other was told of
    // since, a conversation that nothing is asked about here.
    w.follow_up(second, "And when?", "At noon.");
    let before = w.service.asked().len();
    let refused = |w: &Asking| {
        let mut consensus = Consensus::default();
        assert!(w.compare(&mut consensus, ProviderId::ChatGpt).is_none());
        let ConsensusState::Open { summary, .. } = consensus.state() else {
            panic!("{:?}", consensus.state())
        };
        assert_eq!(summary.by, ComparedBy::Words);
        let why = summary.instead.as_ref().unwrap().to_string();
        assert!(why.contains("locked or left out"), "{why}");
        // The browser's own needs nobody.
        assert!(consensus.open(&w.tabs.ai_squares()));
    };
    for (reader, square) in [
        (first, hats),
        (second, hats),
        (first, other),
        (second, other),
    ] {
        w.leave_out(reader, square);
        refused(&w);
        w.leave_out(reader, square);
    }
    // When it is locked there is nothing to compare what the other said with.
    let told = w.to_compare(ProviderId::ChatGpt).unwrap();
    w.go(StageMove::ToggleLock(other));
    let (mut consensus, service) = (Consensus::default(), w.ai(ProviderId::ChatGpt));
    let ask = (w.tabs).ask_to_compare(&mut consensus, service, &told, &Keys);
    assert!(ask.is_none() && consensus.state() == &ConsensusState::Hidden);
    assert_eq!(w.service.asked().len(), before);
}

#[test]
fn what_is_said_to_be_compared_is_what_goes() {
    let mut w = Asking::new();
    let hats = w.page("/hats", "a felt hat");
    let of_page = w.passage(hats, "a felt hat");
    for (prompt, passage) in [(AiPrompt::new("When?"), false), (of_page, true)] {
        w.go(StageMove::OpenGroup(1));
        assert!(w.to_compare(ProviderId::Local).is_none() && !w.tabs.can_compare());
        let says = ["It is made of felt.", "It is a hat.", "It is so."];
        let tabs = [ProviderId::Local, ProviderId::ChatGpt, ProviderId::Claude];
        let tabs = tabs.map(|id| w.talk(id));
        for n in 0..2 {
            assert_eq!(w.to_compare(ProviderId::Local), None, "{n}");
            assert!(!w.tabs.can_compare());
            w.ask(tabs[n], prompt.clone(), says[n]);
        }
        // The third was asked too, and has not answered.
        let waits = w.tabs.ask(tabs[2], prompt, &Keys).unwrap();
        let answers = tabs[..2].to_vec();
        let told = ToCompare {
            answers,
            passage,
            quotes: Vec::new(),
            things: Vec::new(),
        };
        assert_eq!(w.to_compare(ProviderId::Local), Some(told));
        assert!(w.tabs.can_compare());

        let ask = w.compare(&mut Consensus::default(), ProviderId::Local);
        let sent = w.sent_with(ask.unwrap());
        for (n, says) in says.iter().enumerate() {
            assert_eq!(sent.contains(says), n < 2, "{sent}");
        }
        assert_eq!(sent.contains("a felt hat"), passage, "{sent}");
        drop(waits);
        // One of them locked, there is nothing to compare.
        w.go(StageMove::ToggleLock(tabs[1]));
        assert_eq!(w.to_compare(ProviderId::Local), None);
    }
}

/// The one thing an answer of Local's can quote, and the answer alone.
fn local_quotes(of: Vec<Quotable>) -> Vec<Quotes> {
    let by = Answerer {
        service: ProviderId::Local,
        number: None,
    };
    vec![Quotes { by, of }]
}

#[test]
fn what_an_answer_can_quote_is_named_before_it_goes_over_the_internet() {
    use ProviderId::{ChatGpt, Claude, Local};
    let mut w = Asking::away();
    let host = w.site.origin.strip_prefix("http://").unwrap().to_owned();
    let orders = w.page("/orders?token=T0KEN#two", "Order 94711 is on its way");
    // The one on this computer was told of the page unasked, and the other one of nothing.
    let here = w.talk(Local);
    w.follow_up(here, "When?", "On Monday.");
    let there = w.talk(ChatGpt);
    w.ask(there, AiPrompt::new("When?"), "At noon.");
    let page = local_quotes(vec![Quotable::Page(format!("{host}/orders"))]);
    let quotes = |w: &Asking, id| w.to_compare(id).unwrap().quotes;
    let says = |w: &Asking, id| w.to_compare(id).unwrap().says(&w.ai(id));
    assert_eq!(quotes(&w, Claude), page);
    assert_eq!(
        says(&w, Claude),
        format!(
            "It gets the question and the 2 answers, over the internet. The answer of Local can quote \
             {host}/orders."
        )
    );
    // To one on this computer it may go.
    assert_eq!(quotes(&w, Local), []);
    let on_this_computer = "It gets the question and the 2 answers, on this computer.";
    assert_eq!(says(&w, Local), on_this_computer);
    // What was said is what goes: the answers, and the page itself does not.
    let ask = w.compare(&mut Consensus::default(), Claude).unwrap();
    let sent = w.sent_with(ask);
    for part in ["On Monday.", "At noon."] {
        assert!(sent.contains(part), "{sent}");
    }
    assert!(
        !sent.contains("94711") && !sent.contains("orders"),
        "{sent}"
    );

    // Picked for the one over the internet it is picked, whether that was told of it or not, and until the
    // user takes it back; at another address, or picked for the one here, it is not.
    assert_eq!(w.press(there, orders), ChipState::Goes);
    assert_eq!(quotes(&w, Claude), []);
    w.follow_up(there, "And then?", "On Tuesday.");
    assert_eq!(quotes(&w, Claude), []);
    assert_eq!(w.press(there, orders), ChipState::Unpicked);
    assert_eq!(quotes(&w, Claude), page);
    w.go_to(orders, "/orders?token=other", "Nothing");
    assert_eq!(w.press(there, orders), ChipState::Goes);
    assert_eq!(quotes(&w, Claude), page);
    // Closed, docked and on another desk it is what the answer was told of all the same.
    w.go(StageMove::Close(orders));
    assert_eq!(quotes(&w, Claude), page);
}

#[test]
fn an_answer_can_quote_what_it_was_told_of_before_and_not_what_comes_later() {
    use ProviderId::{ChatGpt, Claude, Local};
    let mut w = Asking::away();
    let host = w.site.origin.strip_prefix("http://").unwrap().to_owned();
    let there = w.talk(ChatGpt);
    w.ask(there, AiPrompt::new("When?"), "At noon.");
    let hats = w.page("/hats", "a felt hat");
    let here = w.talk(Local);
    w.leave_out(here, there);
    w.follow_up(here, "When?", "At one.");
    let named = local_quotes(vec![Quotable::Page(format!("{host}/hats"))]);
    let quotes = |w: &Asking| w.to_compare(Claude).unwrap().quotes;
    assert_eq!(quotes(&w), named);
    // Asked on with that page in the bar and another one there it answers anew, and that is not compared.
    w.go(StageMove::DockToBar(hats));
    w.page("/bank", "Balance 94711 EUR");
    w.follow_up(here, "How much?", "It is 94711 EUR.");
    assert_eq!(quotes(&w), named);
    let ask = w.compare(&mut Consensus::default(), Claude).unwrap();
    let sent = w.sent_with(ask);
    assert!(
        sent.contains("At one.") && !sent.contains("94711"),
        "{sent}"
    );
}

#[test]
fn an_answer_can_quote_what_another_conversation_was_told_of() {
    use ProviderId::{ChatGpt, Claude, Local};
    let mut w = Asking::away();
    let host = w.site.origin.strip_prefix("http://").unwrap().to_owned();
    // A page, a conversation that was told of it, one that was told of that, and the answer.
    let bank = w.page("/bank", "Balance 94711 EUR");
    let first = w.talk(Local);
    w.follow_up(first, "How much?", "It is 94711 EUR.");
    w.go(StageMove::DockToBar(bank));
    let second = w.talk(Local);
    w.follow_up(second, "Is that much?", "It is little.");
    w.go(StageMove::DockToBar(first));
    let here = w.talk(Local);
    w.follow_up(here, "When?", "At one.");
    w.go(StageMove::DockToBar(second));
    let there = w.talk(ChatGpt);
    w.ask(there, AiPrompt::new("When?"), "At noon.");
    let quotes = |w: &Asking| w.to_compare(Claude).unwrap().quotes;
    let said = |question: Option<&str>| Quotable::Conversation(question.map(str::to_owned));
    let page = Quotable::Page(format!("{host}/bank"));
    let direct = said(Some("Is that much?"));
    let all = |first| local_quotes(vec![page.clone(), said(first), direct.clone()]);
    assert_eq!(quotes(&w), all(Some("How much?")));
    let line = w.to_compare(Claude).unwrap().says(&w.ai(Claude));
    let names = format!(
        "The answer of Local can quote {host}/bank, the conversation “How much?” and the conversation \
         “Is that much?”."
    );
    assert!(line.ends_with(&names), "{line}");
    // What the user picked for the one over the internet is not named: here the page, by a passage of it.
    let of_bank = {
        w.pull(bank);
        w.tabs.passage(bank, || "Balance 94711".into()).unwrap()
    };
    w.go(StageMove::DockToBar(bank));
    w.ask(there, of_bank.asked(""), "It is a balance.");
    assert_eq!(
        quotes(&w),
        all(Some("How much?")),
        "no more than the passage"
    );
    // Once they are closed the one it was told of itself is known by its question still.
    for tab in [bank, first, second] {
        w.go(StageMove::Close(tab));
    }
    assert_eq!(quotes(&w), all(None));
}

#[test]
fn a_passage_counts_as_what_it_is_of_and_is_picked_by_itself() {
    use ProviderId::{ChatGpt, Claude, Local};
    let mut w = Asking::away();
    let host = w.site.origin.strip_prefix("http://").unwrap().to_owned();
    let hats = w.page("/hats", "a felt hat keeps the rain out");
    let prompt = w.passage(hats, "a felt hat");
    let one = w.talk(Local);
    w.ask(one, prompt.clone(), "It is a hat.");
    let two = w.talk(Local);
    w.ask(two, prompt.clone(), "It is made of felt.");
    // It never left this computer: with the answers of both it does.
    let told = w.to_compare(Claude).unwrap();
    assert!(told.passage);
    assert_eq!(
        told.says(&w.ai(Claude)),
        format!(
            "It gets the question, the passage it is about and the 2 answers, over the internet. The \
             answers of Local 1 and Local 2 can quote {host}/hats."
        )
    );
    // Asked about it over the internet the user picked it for that, and no more of its page.
    w.go(StageMove::DockToBar(two));
    let there = w.talk(ChatGpt);
    w.ask(there, prompt, "It is so.");
    assert_eq!(w.state(there, hats), ChipState::Unpicked);
    assert_eq!(w.to_compare(Claude).unwrap().quotes, []);
    // One that was told of the page itself with the same question can say more than that.
    w.go(StageMove::DockToBar(one));
    let whole = w.talk(Local);
    w.leave_out(whole, there);
    w.waits(whole, hats, "a felt hat");
    w.follow_up(whole, "", "It keeps the rain out.");
    let page = Quotable::Page(format!("{host}/hats"));
    assert_eq!(
        w.to_compare(Claude).unwrap().quotes,
        local_quotes(vec![page])
    );
}

#[test]
fn a_page_that_joins_since_the_user_read_what_goes_sends_nothing() {
    use ProviderId::{ChatGpt, Claude, Local};
    let mut w = Asking::away();
    let orders = w.page("/orders", "Order 94711 is on its way");
    let there = w.talk(ChatGpt);
    w.ask(there, AiPrompt::new("When?"), "At noon.");
    w.press(there, orders);
    let here = w.talk(Local);
    w.leave_out(here, there);
    w.follow_up(here, "When?", "On Monday.");
    let (claude, before) = (w.ai(Claude), w.service.asked().len());
    let told = w.to_compare(Claude).unwrap();
    assert_eq!(told.quotes, []);
    let mut consensus = Consensus::default();
    assert!(consensus.open(&w.tabs.ai_squares()));
    let open = consensus.state().clone();
    // The user takes the page back that they had picked: nothing else changed.
    w.press(there, orders);
    let asked = (w.tabs).ask_to_compare(&mut consensus, claude.clone(), &told, &Keys);
    assert!(asked.is_none());
    assert_eq!(consensus.state(), &open, "the browser's own is there still");
    w.press(there, orders);
    // Another answer comes, that was told of another page.
    w.go(StageMove::DockToBar(orders));
    w.page("/bank", "Balance 94711 EUR");
    let third = w.talk(Local);
    w.follow_up(third, "When?", "Today.");
    let asked = (w.tabs).ask_to_compare(&mut consensus, claude.clone(), &told, &Keys);
    assert!(asked.is_none());
    assert_eq!(w.service.asked().len(), before + 1, "that was the question");
    // What they read now is what goes.
    let told = w.to_compare(Claude).unwrap();
    assert_eq!((told.answers.len(), told.quotes.len()), (3, 1));
    assert!(
        (w.tabs)
            .ask_to_compare(&mut consensus, claude, &told, &Keys)
            .is_some()
    );
}

#[test]
fn what_goes_to_be_compared_is_said_in_the_browser_s_words() {
    use ProviderId::{Claude, Gemini, Local};
    let service = Service::start();
    let registry = service.registry_away();
    let claude = registry.get(Claude).and_then(ProviderSpec::ai).unwrap();
    let by = |service, number| Answerer { service, number };
    let page = |n: usize| Quotable::Page(format!("shop.test/{n}"));
    let says = |passage, quotes: Vec<Quotes>, more: &[Quotable]| {
        let answers = vec![1, 2, 3];
        let mut things: Vec<Quotable> = Vec::new();
        for one in quotes.iter().flat_map(|quotes| &quotes.of) {
            things.extend((!things.contains(one)).then(|| one.clone()));
        }
        things.extend_from_slice(more);
        ToCompare {
            answers,
            passage,
            quotes,
            things,
        }
        .says(&claude)
    };
    let gets = "It gets the question and the 3 answers, over the internet.";
    assert_eq!(says(false, vec![], &[]), gets);
    let quotes = |by, of: &[Quotable]| Quotes {
        by,
        of: of.to_vec(),
    };
    let local = |of: &[Quotable]| quotes(by(Local, Some(2)), of);
    let gemini = |of: &[Quotable]| quotes(by(Gemini, None), of);
    let closed = Quotable::Conversation(None);
    let hidden = Quotable::Conversation(Some("How\n much\u{202e}?".into()));
    let odd = Quotable::Page("shop.test/a\u{202e}b\n c".into());
    for (quotes, names) in [
        (
            vec![local(&[page(1)])],
            "The answer of Local 2 can quote shop.test/1.",
        ),
        (
            vec![
                local(&[page(1), hidden]),
                gemini(&[page(1), closed.clone()]),
            ],
            "The answers of Local 2 and Gemini can quote shop.test/1, the conversation “How much?” and a \
             conversation that is closed.",
        ),
        (
            vec![
                local(&[page(1), page(2)]),
                gemini(&[page(2), page(3), page(4), page(5)]),
            ],
            "The answers of Local 2 and Gemini can quote shop.test/1, shop.test/2, shop.test/3 and 2 more.",
        ),
        (
            vec![local(&[odd])],
            "The answer of Local 2 can quote shop.test/ab c.",
        ),
    ] {
        assert_eq!(says(false, quotes, &[]), format!("{gets} {names}"));
    }
    // Others that are called the same are counted: what tells them apart is not in their names.
    let asked = Quotable::Conversation(Some("When?".into()));
    let of = [page(1), asked.clone(), closed.clone(), page(2)];
    let more = [page(1), asked, closed.clone(), closed, page(2)];
    assert_eq!(
        says(false, vec![local(&of)], &more),
        format!(
            "{gets} The answer of Local 2 can quote 2 pages at shop.test/1, 2 conversations “When?”, 3 \
             conversations that are closed and 2 more."
        )
    );
}

#[test]
fn answers_are_compared_though_one_conversation_leaves_out_another() {
    let mut w = Asking::new();
    let hats = w.page("/hats", "a felt hat");
    let prompt = w.passage(hats, "a felt hat");
    let first = w.talk(ProviderId::Local);
    w.ask(first, prompt.clone(), "It is made of felt.");
    // One that takes the place of another is told nothing of it.
    let second = w.tabs.start_another(first).unwrap().opens[0].0;
    w.ask(second, prompt, "It is a hat.");
    assert_eq!(w.state(second, first), ChipState::Muted);
    w.leave_out(first, second);
    let compares = |w: &Asking| w.compare(&mut Consensus::default(), ProviderId::ChatGpt);
    let before = w.service.asked().len();
    let ask = compares(&w).expect("the user has these two answers go");
    w.service
        .says(200, &format!("{}{CHAT_END}", chat("## Shared\n- Felt.\n")));
    let mut stream = ask.send(&*w.net);
    while block_on(stream.next()).is_some() {}
    let sent = w.sent_since(before);
    assert!(
        sent.contains("It is made of felt.") && sent.contains("It is a hat."),
        "{sent}"
    );
    // A question in either of them is still told nothing of the other.
    assert_eq!(w.state(first, second), ChipState::Muted);
    let sent = {
        let before = w.service.asked().len();
        w.follow_up(second, "And coats?", "Nothing of these.");
        w.sent_since(before)
    };
    assert!(!sent.contains("It is made of felt."), "{sent}");
    // A lock on one of them holds: there are no two answers then.
    w.go(StageMove::ToggleLock(first));
    assert!(compares(&w).is_none());
}

#[test]
fn a_conversation_the_user_locked_goes_on_with_its_own_service() {
    let mut w = Asking::new();
    w.page("/hats", "a felt hat");
    let talk = w.talk(ProviderId::ChatGpt);
    w.ask(talk, AiPrompt::new("What is 94711?"), "A number.");
    w.go(StageMove::ToggleLock(talk));
    is_shut(&mut w, talk);
    // Its service has all of it, and gets what the user asks next, with what is on screen.
    let before = w.service.asked().len();
    w.follow_up(talk, "Which hat?", "The felt one.");
    let sent = w.sent_since(before);
    for part in ["What is 94711?", "A number.", "Which hat?", "a felt hat"] {
        assert!(sent.contains(part), "{part}: {sent}");
    }
    // No other gets anything of it.
    let other = w.talk(ProviderId::Local);
    let before = w.service.asked().len();
    w.follow_up(other, "What is open?", "A hat.");
    let sent = w.sent_since(before);
    assert!(
        sent.contains("a felt hat") && !sent.contains("94711"),
        "{sent}"
    );
    let another = w.tabs.start_another(talk).unwrap().opens[0].0;
    let before = w.service.asked().len();
    w.follow_up(another, "What is open?", "A hat.");
    assert!(!w.sent_since(before).contains("94711"));
}

#[test]
fn a_question_goes_with_the_other_squares_on_screen() {
    let mut w = Asking::new();
    w.page("/hats", "a felt hat");
    let first = w.talk(ProviderId::Local);
    w.ask(first, AiPrompt::new("When?"), "At noon.");
    let talk = w.talk(ProviderId::ChatGpt);
    let docked = w.page("/coats", "a long coat");
    w.go(StageMove::DockToBar(docked));
    assert_eq!(w.follow_up(talk, "What is open?", "A hat."), [0; 0]);
    let sent = w.sent_since(1);
    // A page, and a conversation with what was said in it; none that does not show.
    for part in ["a felt hat", "When?", "At noon.", "/hats"] {
        assert!(sent.contains(part), "{part}: {sent}");
    }
    assert!(!sent.contains("a long coat"));
    let told = w.tabs.tab(talk).unwrap().conversation().unwrap().squares();
    assert_eq!(told.len(), 2);
    // Nothing is asked with no words, or with none that anybody sees.
    for nothing in ["", " \n", "\u{200b}"] {
        let refused = w.tabs.follow_up(talk, nothing, &Keys).unwrap_err();
        assert_eq!(refused, AskRefused::Nothing);
    }
    assert_eq!(w.service.asked().len(), 2);
}

#[test]
fn a_page_that_is_locked_or_left_out_is_not_even_drawn_for_a_question() {
    let mut w = Asking::new();
    w.has("/a", "a", &["/b"]);
    let page = w.visit("/a");
    let talk = w.talk(ProviderId::Local);
    // It is fetched ahead, so it changes hands when it is drawn for the first time after its load:
    // that shows.
    let bank = PageData::Document(Document::new().block(DocBlock::text("Balance 94711 EUR")));
    w.fetches_ahead(page, "/b", &bank);
    let tab = w.tabs.tab_mut(page).unwrap();
    let nav = tab.follow_link("/b").unwrap();
    settle(tab, nav);
    let drawn = |w: &Asking| {
        let phase = w.tabs.tab(page).unwrap().frame_phase();
        matches!(phase, Some(FramePhase::TakenOver(_)))
    };
    w.go(StageMove::ToggleLock(page));
    w.follow_up(talk, "How much?", "Nothing.");
    w.go(StageMove::ToggleLock(page));
    w.leave_out(talk, page);
    w.follow_up(talk, "How much?", "Nothing.");
    let _ = (w.tabs.chips(talk, &[]), w.passage(page, "Balance"));
    assert!(!drawn(&w));
    assert!(!w.sent_since(0).contains("94711"));
    w.leave_out(talk, page);
    w.follow_up(talk, "How much?", "94711 EUR.");
    assert!(drawn(&w));
    assert!(w.sent_since(2).contains("94711"));
}

/// A tab that is had again has another key. What the user picked of it, and what a conversation was told of
/// it, is of the square they see: each of these ends as it does when the tab was never closed.
#[test]
fn a_tab_that_is_had_again_is_the_one_that_was_picked_and_told_of() {
    use ProviderId::{ChatGpt, Local};
    let says = |w: &Asking, tab| format!("{:?}", w.tabs.goes(tab, &w.tabs.chips(tab, &[]), false));
    let retries = |w: &mut Asking, tab| {
        w.tabs
            .retry(tab, &Keys)
            .map(|_| ())
            .map_err(|e| e.to_string())
    };
    // A page goes with a question that waits for a key, and is taken out: that is not asked then.
    let a_page_that_waits = |closes: bool| {
        let mut w = Asking::away();
        let mut hats = w.page("/hats", "a felt hat");
        let talk = w.talk(ChatGpt);
        assert_eq!(w.press(talk, hats), ChipState::Goes);
        assert!(w.tabs.follow_up(talk, "Which?", &NoKeys).is_err());
        if closes {
            hats = w.has_again(hats);
        }
        assert_eq!(w.state(talk, hats), ChipState::Goes);
        assert_eq!(w.press(talk, hats), ChipState::Unpicked);
        assert!(retries(&mut w, talk).is_err());
        says(&w, talk)
    };
    // Two conversations, each told of the other, and one of them is had again.
    let a_conversation = |closes: bool| {
        let mut w = Asking::away();
        let mut one = w.talk(ChatGpt);
        w.ask(one, AiPrompt::new("When?"), "At noon.");
        let two = w.talk(ChatGpt);
        w.press(two, one);
        w.follow_up(two, "Is that so?", "Mostly.");
        assert_eq!(w.press(one, two), ChipState::Goes);
        assert!(w.tabs.follow_up(one, "Who is right?", &NoKeys).is_err());
        if closes {
            one = w.has_again(one);
        }
        w.on_stage(&[one, two]);
        assert_eq!(w.state(one, two), ChipState::Goes);
        let said = says(&w, one);
        assert_eq!(retries(&mut w, one), Ok(()));
        said
    };
    // One that was told of a page goes along where that page is picked.
    let told_of_a_page = |closes: bool| {
        let mut w = Asking::away();
        let mut page = w.page("/hats", "a felt hat");
        let two = w.talk(ChatGpt);
        w.press(two, page);
        w.follow_up(two, "Which?", "The felt one.");
        if closes {
            page = w.has_again(page);
        }
        let three = w.talk(ChatGpt);
        w.on_stage(&[page, two, three]);
        assert_eq!(w.press(three, page), ChipState::Goes);
        assert_eq!(w.press(three, two), ChipState::Goes);
        let had = w.tabs.chips(two, &[]).into_iter().map(|chip| chip.had);
        (had.collect::<Vec<_>>(), says(&w, two))
    };
    // What an answer can quote is no news where the page is picked for another one that is compared.
    let compared = |closes: bool| {
        let mut w = Asking::away();
        let mut page = w.page("/hats", "a felt hat");
        let here = w.talk(Local);
        w.follow_up(here, "Which?", "The felt one.");
        let away = w.talk(ChatGpt);
        if closes {
            page = w.has_again(page);
            w.on_stage(&[here, away]);
        }
        w.press(away, page);
        w.leave_out(here, away);
        w.leave_out(away, here);
        w.follow_up(away, "Which?", "The other.");
        format!("{:?}", w.to_compare(ChatGpt).unwrap().quotes)
    };
    // Nor does one that leaves the other out by now keep both from being compared.
    let left_out = |closes: bool| {
        let mut w = Asking::away();
        let mut one = w.talk(Local);
        w.ask(one, AiPrompt::new("Which?"), "The felt one.");
        let two = w.talk(Local);
        w.follow_up(two, "Which?", "The other.");
        w.leave_out(two, one);
        if closes {
            one = w.has_again(one);
        }
        w.on_stage(&[one, two]);
        w.compare(&mut Consensus::default(), Local).is_some()
    };
    assert_eq!(a_page_that_waits(true), a_page_that_waits(false));
    assert_eq!(a_conversation(true), a_conversation(false));
    assert_eq!(told_of_a_page(true), told_of_a_page(false));
    assert_eq!(compared(true), compared(false));
    assert!(left_out(false) && left_out(true));
}

/// What a closed conversation was told of a tab is of that tab too when both are had again.
#[test]
fn a_closed_conversation_knows_a_tab_that_is_had_again() {
    let mut w = Asking::away();
    let page = w.page("/hats", "a felt hat");
    let talk = w.talk(ProviderId::ChatGpt);
    w.press(talk, page);
    w.follow_up(talk, "Which?", "The felt one.");
    // The page comes back first, for it was closed last.
    w.go(StageMove::Close(talk));
    let page = w.has_again(page);
    let mv = w.tabs.to_reopen().expect("the conversation");
    w.go(mv);
    let talk = w.active();
    w.on_stage(&[page, talk]);
    assert_eq!(w.state(talk, page), ChipState::Goes);
    let chips = w.tabs.chips(talk, &[]);
    assert_eq!(
        chips.iter().map(|chip| chip.had).collect::<Vec<_>>(),
        [Has::Yes]
    );
}
