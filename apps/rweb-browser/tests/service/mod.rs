//! A stand-in for the AI services and web searches of the browser's tests: a service on a loopback
//! port that streams what the test lets go, chunk by chunk, and keeps every request it got, headers
//! and body; the registries that have every provider reached there, as on this computer or as over the
//! internet; and the keys a test has.

#![allow(dead_code)]

use std::collections::VecDeque;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use rweb_browser::ai::{self, AiConversation};
use rweb_browser::net::ThreadedFetcher;
use rweb_browser::providers::{
    AiWireFormat, Endpoint, ProviderId, ProviderKind, ProviderRegistry, ProviderSpec, Secret,
    SecretLookup, vars,
};
use rweb_runtime::transport::{FetchError, Fetcher, LocalFuture, Request, Response};
use tokio::sync::mpsc;

/// The key of the services that take one.
pub const KEY: &str = "key-of-the-test-1234";

/// Looks up [`KEY`], for a service that takes one.
pub struct Keys;

impl SecretLookup for Keys {
    fn secret(&self, name: &str) -> Option<Secret> {
        assert!(name.ends_with("_API_KEY"), "{name}");
        Some(Secret::new(KEY))
    }
}

/// No key at all.
pub struct NoKeys;

impl SecretLookup for NoKeys {
    fn secret(&self, _: &str) -> Option<Secret> {
        None
    }
}

/// A request as the service got it.
#[derive(Clone, Debug)]
pub struct Asked {
    /// The path and query.
    pub target: String,
    /// The headers.
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: serde_json::Value,
}

impl Asked {
    /// The value of header `name`.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// Whether [`KEY`] is anywhere in it.
    pub fn holds_the_key(&self) -> bool {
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
pub struct Service {
    _rt: tokio::runtime::Runtime,
    /// Where it is, `http://127.0.0.1:<port>`.
    pub origin: String,
    asked: Arc<Mutex<Vec<Asked>>>,
    replies: Arc<Mutex<VecDeque<Reply>>>,
}

impl Service {
    /// Starts it.
    pub fn start() -> Self {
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
    pub fn answers(&self, status: u16) -> Part {
        self.reply(status, None)
    }

    /// [`Service::answers`], pointing to `location`.
    pub fn reply(&self, status: u16, location: Option<String>) -> Part {
        let (tx, rx) = mpsc::unbounded_channel();
        self.replies.lock().unwrap().push_back(Reply {
            status,
            location,
            body: Chunks(rx),
        });
        Part(tx)
    }

    /// The next answer, whole.
    pub fn says(&self, status: u16, body: &str) {
        self.answers(status).send(body);
    }

    /// The requests it got, oldest first.
    pub fn asked(&self) -> Vec<Asked> {
        self.asked.lock().unwrap().clone()
    }

    /// The services, each reached here as the real one is.
    pub fn registry(&self) -> ProviderRegistry {
        self.reached(|_| self.origin.clone())
    }

    /// The same, where those that are not on this computer are over the internet, for whoever asks where a
    /// question goes: at `https://claude.test` and the like, names that nobody has. What they are asked
    /// comes here through [`Service::network`], and goes nowhere without it.
    pub fn registry_away(&self) -> ProviderRegistry {
        self.reached(|id| format!("https://{}.{AWAY}", id.name().to_lowercase()))
    }

    /// The browser's network for AI services, which brings here what is asked of those of
    /// [`Service::registry_away`]. It lets no request go anywhere else.
    pub fn network(&self) -> Rc<dyn Fetcher> {
        Rc::new(Network {
            net: ai::network().unwrap(),
            here: self.origin.clone(),
        })
    }

    fn reached(&self, origin: impl Fn(ProviderId) -> String) -> ProviderRegistry {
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
                endpoint: Endpoint::parse(&format!("{}{path}", origin(id))).unwrap(),
                wire,
                model: "a-model".into(),
                api_key_env,
            };
            registry.set(ProviderSpec::new(id, kind).unwrap());
        }
        registry
    }

    /// An empty conversation with service `id`.
    pub fn talk(&self, id: ProviderId) -> AiConversation {
        AiConversation::new(self.registry().get(id).and_then(|s| s.ai()).unwrap())
    }
}

/// The end of the names that [`Service::registry_away`] has.
const AWAY: &str = "test";

/// See [`Service::network`].
struct Network {
    net: ThreadedFetcher,
    here: String,
}

impl Fetcher for Network {
    fn fetch(&self, mut request: Request) -> LocalFuture<Result<Response, FetchError>> {
        if let Some(asked) = request.url.strip_prefix("https://") {
            let (host, path) = asked.split_once('/').unwrap();
            assert!(host.ends_with(&format!(".{AWAY}")), "{host}");
            request.url = format!("{}/{path}", self.here);
        }
        assert!(request.url.starts_with(&self.here), "{}", request.url);
        self.net.fetch(request)
    }
}

/// The test's end of an answer's body.
pub struct Part(pub mpsc::UnboundedSender<Vec<u8>>);

impl Part {
    /// Sends `bytes`.
    pub fn send(&self, bytes: &str) {
        self.0.send(bytes.as_bytes().to_vec()).unwrap();
    }
}

/// One chunk of an answer in the OpenAI format.
pub fn chat(text: &str) -> String {
    let chunk = serde_json::json!({"choices": [{"delta": {"content": text}}]});
    format!("data: {chunk}\n\n")
}

/// The end of an answer in the OpenAI format.
pub const CHAT_END: &str =
    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
