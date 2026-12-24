//! Searches and AI services end to end: the browser's own network thread against a service on a
//! loopback port that streams what the test lets go, chunk by chunk, and keeps every request it
//! got, headers and body.

mod sites;

use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use rweb::doc::{DocBlock, InlineSpan};
use rweb_browser::ai::{
    self, AiConversation, AiError, AiEvent, AiExchange, AiPrompt, AiTurn, AnswerStream, Ending,
};
use rweb_browser::net::ThreadedFetcher;
use rweb_browser::providers::{
    AiWireFormat, ComposerInput, Endpoint, LaunchTarget, ProviderId, ProviderKind,
    ProviderRegistry, ProviderSpec, Secret, SecretLookup, vars,
};
use rweb_browser::synthesis::{
    AiSquare, ComparedBy, Consensus, ConsensusState, ContextRefused, ScreenSquareSource,
    build_highlight_prompt, collect_screen_context,
};
use sites::block_on;
use tokio::sync::mpsc;

const KEY: &str = "key-of-the-test-1234";

/// The key of the services that take one.
struct Keys;

impl SecretLookup for Keys {
    fn secret(&self, name: &str) -> Option<Secret> {
        assert!(name.ends_with("_API_KEY"), "{name}");
        Some(Secret::new(KEY))
    }
}

/// No key at all.
struct NoKeys;

impl SecretLookup for NoKeys {
    fn secret(&self, _: &str) -> Option<Secret> {
        None
    }
}

/// A request as the service got it.
#[derive(Clone, Debug)]
struct Asked {
    target: String,
    headers: Vec<(String, String)>,
    body: serde_json::Value,
}

impl Asked {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn holds_the_key(&self) -> bool {
        format!("{self:?}").contains(KEY)
    }
}

/// The body of an answer: what the test sends, until it lets go of its end.
struct Chunks(mpsc::UnboundedReceiver<Vec<u8>>);

impl futures_core::Stream for Chunks {
    type Item = Result<Vec<u8>, std::convert::Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx).map(|chunk| chunk.map(Ok))
    }
}

struct Reply {
    status: u16,
    location: Option<String>,
    body: Chunks,
}

/// A service on a loopback port: it answers its requests in the order the answers were given.
struct Service {
    _rt: tokio::runtime::Runtime,
    origin: String,
    asked: Arc<Mutex<Vec<Asked>>>,
    replies: Arc<Mutex<VecDeque<Reply>>>,
}

impl Service {
    fn start() -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let listener = rt
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let asked: Arc<Mutex<Vec<Asked>>> = Arc::default();
        let replies: Arc<Mutex<VecDeque<Reply>>> = Arc::default();
        let (a, r) = (asked.clone(), replies.clone());
        rt.spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (asked, replies) = (a.clone(), r.clone());
                let service = hyper::service::service_fn(move |req: hyper::Request<Incoming>| {
                    let (asked, replies) = (asked.clone(), replies.clone());
                    async move {
                        let (head, body) = req.into_parts();
                        let body = body.collect().await?.to_bytes();
                        asked.lock().unwrap().push(Asked {
                            target: head.uri.to_string(),
                            headers: head
                                .headers
                                .iter()
                                .map(|(n, v)| {
                                    let value = String::from_utf8_lossy(v.as_bytes());
                                    (n.to_string(), value.into_owned())
                                })
                                .collect(),
                            body: serde_json::from_slice(&body).unwrap_or_default(),
                        });
                        let reply = replies.lock().unwrap().pop_front();
                        let reply = reply.expect("the test has an answer for each request");
                        let mut b = hyper::Response::builder()
                            .status(reply.status)
                            .header("set-cookie", "who=the-user");
                        if let Some(to) = reply.location {
                            b = b.header("location", to);
                        }
                        Ok::<_, hyper::Error>(
                            b.body(axum::body::Body::from_stream(reply.body)).unwrap(),
                        )
                    }
                });
                tokio::spawn(
                    hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service),
                );
            }
        });
        Self {
            _rt: rt,
            origin,
            asked,
            replies,
        }
    }

    /// The next answer: `status`, and what the test sends through what this returns.
    fn answers(&self, status: u16) -> Part {
        self.reply(status, None)
    }

    fn reply(&self, status: u16, location: Option<String>) -> Part {
        let (tx, rx) = mpsc::unbounded_channel();
        self.replies.lock().unwrap().push_back(Reply {
            status,
            location,
            body: Chunks(rx),
        });
        Part(tx)
    }

    /// The next answer, whole.
    fn says(&self, status: u16, body: &str) {
        self.answers(status).send(body);
    }

    fn asked(&self) -> Vec<Asked> {
        self.asked.lock().unwrap().clone()
    }

    /// The services, each reached here as the real one is.
    fn registry(&self) -> ProviderRegistry {
        let mut registry = ProviderRegistry::configured(&|name| match name {
            vars::SEARCH_URL => Some(format!("{}/find?q={{q}}", self.origin)),
            vars::LOCAL_URL => Some(format!("{}/v1/chat/completions", self.origin)),
            _ => None,
        })
        .unwrap();
        for (id, path, wire, api_key_env) in [
            (
                ProviderId::Claude,
                "/v1/messages",
                AiWireFormat::AnthropicMessages,
                "ANTHROPIC_API_KEY",
            ),
            (
                ProviderId::Gemini,
                "/v1beta/models",
                AiWireFormat::GeminiStream,
                "GEMINI_API_KEY",
            ),
            (
                ProviderId::ChatGpt,
                "/v1/chat",
                AiWireFormat::OpenAiChat,
                "OPENAI_API_KEY",
            ),
        ] {
            let kind = ProviderKind::CloudAi {
                endpoint: Endpoint::parse(&format!("{}{path}", self.origin)).unwrap(),
                wire,
                model: "a-model".into(),
                api_key_env,
            };
            registry.set(ProviderSpec::new(id, kind).unwrap());
        }
        registry
    }

    /// An empty conversation with service `id`.
    fn talk(&self, id: ProviderId) -> AiConversation {
        AiConversation::new(self.registry().get(id).and_then(|s| s.ai()).unwrap())
    }
}

/// The test's end of an answer's body.
struct Part(mpsc::UnboundedSender<Vec<u8>>);

impl Part {
    fn send(&self, bytes: &str) {
        self.0.send(bytes.as_bytes().to_vec()).unwrap();
    }
}

/// One chunk of an answer in the OpenAI format.
fn chat(text: &str) -> String {
    let chunk = serde_json::json!({"choices": [{"delta": {"content": text}}]});
    format!("data: {chunk}\n\n")
}

const CHAT_END: &str =
    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";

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
        read.blocks[1],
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
        build_highlight_prompt(&squares[1], "the balance"),
        Err(ContextRefused::SquareLocked)
    );
    service.says(200, &format!("{}{CHAT_END}", chat("Wool.")));
    let mut c = service.talk(ProviderId::Local);
    let prompt = build_highlight_prompt(&squares[0], "felt hat").unwrap();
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
    let ask = consensus.ask(&squares, preferred.clone(), &Keys).unwrap();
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
    assert_eq!(summary.differing[0].provider, Some(ProviderId::Gemini));
    let sent = service.asked()[2].body.to_string();
    assert!(sent.contains("Bring a hat.") && sent.contains("Leave early."));

    // One that fails leaves the browser's own, and says why.
    service.says(503, "");
    let ask = consensus.ask(&squares, preferred, &Keys).unwrap();
    let mut stream = ask.send(&net);
    while let Some(event) = block_on(stream.next()) {
        consensus.apply(event);
    }
    let ConsensusState::Open { summary, .. } = consensus.state() else {
        panic!("{:?}", consensus.state())
    };
    assert_eq!(summary.by, ComparedBy::Words);
    assert_eq!(summary.instead.as_deref(), Some("the service answered 503"));
}
