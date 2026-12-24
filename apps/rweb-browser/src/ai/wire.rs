//! How the AI services are asked, and how their answers are read: one request and one decoder for
//! each [`AiWireFormat`].
//!
//! An answer comes as server-sent events, or as lines of JSON. [`AnswerDecoder`] takes its bytes
//! in any chunks, keeps at most one event ([`MAX_EVENT_BYTES`]), and gives the text as it comes.
//! What an event holds that it does not know is ignored, as the services ask: they add to them.

use rweb_runtime::transport::{Credentials, Method, Request};
use serde_json::{Value, json};

use super::{AiError, Ending};
use crate::providers::{AiService, AiWireFormat, percent_encoded};

/// The most bytes of one event of an answer: far more than a service sends in one.
pub const MAX_EVENT_BYTES: usize = 1024 * 1024;

/// The longest answer asked for, in tokens, where a service wants to be told.
const MAX_ANSWER_TOKENS: u32 = 64_000;

/// The version of Anthropic's API these requests and events are of.
const ANTHROPIC_VERSION: &str = "2026-10-21";

/// Who says a message of a conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Side {
    /// The user.
    User,
    /// The service.
    Service,
}

/// The request that asks `service` for what follows `messages`, with `key` where it takes one.
/// Neither the URL nor the body holds the key.
pub(super) fn request(
    service: &AiService,
    key: Option<&str>,
    messages: &[(Side, String)],
) -> Request {
    let model = service.model.as_str();
    let turns = |service_role: &str| -> Vec<Value> {
        messages
            .iter()
            .map(|(side, text)| match side {
                Side::User => json!({"role": "user", "content": text}),
                Side::Service => json!({"role": service_role, "content": text}),
            })
            .collect()
    };
    let mut url = service.endpoint.url().to_owned();
    let mut headers = vec![
        ("content-type".to_owned(), "application/json".to_owned()),
        ("accept".to_owned(), "text/event-stream".to_owned()),
    ];
    let mut key_as = |name: &str, scheme: &str| {
        if let Some(key) = key {
            headers.push((name.to_owned(), format!("{scheme}{key}")));
        }
    };
    let body = match service.wire {
        AiWireFormat::OpenAiChat => {
            key_as("authorization", "Bearer ");
            json!({"model": model, "stream": true, "messages": turns("assistant")})
        }
        AiWireFormat::AnthropicMessages => {
            key_as("x-api-key", "");
            headers.push(("anthropic-version".to_owned(), ANTHROPIC_VERSION.to_owned()));
            json!({
                "model": model,
                "max_tokens": MAX_ANSWER_TOKENS,
                "stream": true,
                "messages": turns("assistant"),
            })
        }
        AiWireFormat::GeminiStream => {
            key_as("x-goog-api-key", "");
            url = format!(
                "{}/{}:streamGenerateContent?alt=sse",
                url.trim_end_matches('/'),
                percent_encoded(model)
            );
            let contents: Vec<Value> = messages
                .iter()
                .map(|(side, text)| {
                    let role = match side {
                        Side::User => "user",
                        Side::Service => "model",
                    };
                    json!({"role": role, "parts": [{"text": text}]})
                })
                .collect();
            json!({"contents": contents})
        }
    };
    Request {
        method: Method::Post,
        url,
        headers,
        body: body.to_string().into_bytes(),
        // No cookie goes with it and none is kept: it is not a page's request.
        credentials: Credentials::Omit,
        idempotent: false,
    }
}

/// The message of an error a service answered with, in the shapes the services use.
pub(super) fn error_message(body: &[u8]) -> Option<String> {
    let body: Value = serde_json::from_slice(body).ok()?;
    ["/error/message", "/0/error/message", "/message", "/error"]
        .into_iter()
        .find_map(|at| body.pointer(at)?.as_str().map(str::to_owned))
}

/// What some bytes of an answer came to.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Decoded {
    /// The text they brought.
    pub text: String,
    /// The answer is over, after that text.
    pub over: Option<Result<Ending, AiError>>,
}

/// What one event says.
enum Said {
    /// Nothing the browser shows.
    Nothing,
    /// The last event.
    Last,
    Error(AiError),
}

/// Reads an answer. See the module documentation.
#[derive(Debug)]
pub(super) struct AnswerDecoder {
    wire: AiWireFormat,
    /// The bytes of the line that has not ended.
    line: Vec<u8>,
    /// The `data` of the event that has not ended.
    data: String,
    /// How the service said the answer ends, once it did. The answer is over with the service's
    /// last event, or with its bytes.
    ending: Option<Result<Ending, AiError>>,
}

impl AnswerDecoder {
    pub(super) fn new(wire: AiWireFormat) -> Self {
        Self {
            wire,
            line: Vec::new(),
            data: String::new(),
            ending: None,
        }
    }

    /// Takes the next bytes. Nothing more is asked of it once an answer is over.
    pub(super) fn push(&mut self, mut bytes: &[u8]) -> Decoded {
        let mut out = Decoded::default();
        while let Some(end) = bytes.iter().position(|b| *b == b'\n') {
            let rest = &bytes[end + 1..];
            if let Err(e) = self.hold(&bytes[..end]) {
                out.over = Some(Err(e));
                return out;
            }
            let line = std::mem::take(&mut self.line);
            match self.line(line.strip_suffix(b"\r").unwrap_or(&line), &mut out.text) {
                Said::Nothing => {}
                Said::Last => {
                    out.over = Some(self.end());
                    return out;
                }
                Said::Error(e) => {
                    out.over = Some(Err(e));
                    return out;
                }
            }
            bytes = rest;
        }
        if let Err(e) = self.hold(bytes) {
            out.over = Some(Err(e));
        }
        out
    }

    /// The bytes have ended.
    pub(super) fn finish(&mut self) -> Decoded {
        let mut out = Decoded::default();
        // The last line may have no end, and the last event no empty line after it.
        let line = std::mem::take(&mut self.line);
        for line in [&line[..], b""] {
            if let Said::Error(e) = self.line(line, &mut out.text) {
                out.over = Some(Err(e));
                return out;
            }
        }
        out.over = Some(self.end());
        out
    }

    /// How the answer ended, when nothing more of it comes.
    fn end(&mut self) -> Result<Ending, AiError> {
        self.ending.take().unwrap_or(Err(AiError::Cut))
    }

    /// Adds `bytes` to the line, within what one event may hold.
    fn hold(&mut self, bytes: &[u8]) -> Result<(), AiError> {
        if self.data.len() + self.line.len() + bytes.len() > MAX_EVENT_BYTES {
            return Err(AiError::Unreadable("an event is too large"));
        }
        self.line.extend_from_slice(bytes);
        Ok(())
    }

    /// Takes one line, without its end.
    fn line(&mut self, line: &[u8], text: &mut String) -> Said {
        let Ok(line) = std::str::from_utf8(line) else {
            return Said::Error(AiError::Unreadable("it is not UTF-8"));
        };
        if line.is_empty() {
            let data = std::mem::take(&mut self.data);
            return self.event(&data, text);
        }
        if line.starts_with('{') {
            return self.event(line, text);
        }
        // Another field, or a comment, says nothing here: what an event is, its data says too.
        if let Some(data) = line.strip_prefix("data:") {
            if !self.data.is_empty() {
                self.data.push('\n');
            }
            self.data.push_str(data.strip_prefix(' ').unwrap_or(data));
        }
        Said::Nothing
    }

    /// Takes the data of one event.
    fn event(&mut self, data: &str, text: &mut String) -> Said {
        if data.is_empty() {
            return Said::Nothing;
        }
        if self.wire == AiWireFormat::OpenAiChat && data == "[DONE]" {
            self.ending.get_or_insert(Ok(Ending::Whole));
            return Said::Last;
        }
        let Ok(event) = serde_json::from_str::<Value>(data) else {
            return Said::Error(AiError::Unreadable("an event is not JSON"));
        };
        if let Some(error) = event.get("error").filter(|e| !e.is_null()) {
            let message = error.get("message").unwrap_or(error).as_str();
            return Said::Error(AiError::Service(message.map(str::to_owned)));
        }
        match self.wire {
            AiWireFormat::OpenAiChat => self.open_ai(&event, text),
            AiWireFormat::AnthropicMessages => self.anthropic(&event, text),
            AiWireFormat::GeminiStream => self.gemini(&event, text),
        }
    }

    /// `{"choices":[{"delta":{"content":".."},"finish_reason":null}]}`, then `[DONE]`.
    fn open_ai(&mut self, event: &Value, text: &mut String) -> Said {
        let choice = &event["choices"][0];
        if let Some(t) = choice["delta"]["content"].as_str() {
            text.push_str(t);
        }
        if let Some(reason) = choice["finish_reason"].as_str() {
            self.ending = Some(match reason {
                "length" => Ok(Ending::Length),
                "content_filter" => Err(AiError::Declined(None)),
                _ => Ok(Ending::Whole),
            });
        }
        Said::Nothing
    }

    /// Named events: `content_block_delta` brings text, `message_delta` why it stopped,
    /// `message_stop` is the last. What the model thinks comes as deltas of other types.
    fn anthropic(&mut self, event: &Value, text: &mut String) -> Said {
        match event["type"].as_str() {
            Some("content_block_start") => {
                if let Some(t) = event["content_block"]["text"].as_str() {
                    text.push_str(t);
                }
            }
            Some("content_block_delta") if event["delta"]["type"] == "text_delta" => {
                if let Some(t) = event["delta"]["text"].as_str() {
                    text.push_str(t);
                }
            }
            Some("message_delta") => {
                let delta = &event["delta"];
                if let Some(reason) = delta["stop_reason"].as_str() {
                    self.ending = Some(match reason {
                        "max_tokens" | "model_context_window_exceeded" => Ok(Ending::Length),
                        "refusal" => Err(AiError::Declined(
                            delta["stop_details"]["category"]
                                .as_str()
                                .map(str::to_owned),
                        )),
                        _ => Ok(Ending::Whole),
                    });
                }
            }
            Some("message_stop") => {
                self.ending.get_or_insert(Ok(Ending::Whole));
                return Said::Last;
            }
            _ => {}
        }
        Said::Nothing
    }

    /// `{"candidates":[{"content":{"parts":[{"text":".."}]},"finishReason":"STOP"}]}`. The answer
    /// is over with its bytes: an event with a reason need not be the last.
    fn gemini(&mut self, event: &Value, text: &mut String) -> Said {
        if let Some(reason) = event["promptFeedback"]["blockReason"].as_str() {
            self.ending = Some(Err(AiError::Declined(Some(reason.to_owned()))));
        }
        let candidate = &event["candidates"][0];
        for part in candidate["content"]["parts"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if part["thought"] != true
                && let Some(t) = part["text"].as_str()
            {
                text.push_str(t);
            }
        }
        if let Some(reason) = candidate["finishReason"].as_str() {
            self.ending = Some(match reason {
                "STOP" | "FINISH_REASON_UNSPECIFIED" => Ok(Ending::Whole),
                "MAX_TOKENS" => Ok(Ending::Length),
                other => Err(AiError::Declined(Some(other.to_owned()))),
            });
        }
        Said::Nothing
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{ProviderId, ProviderRegistry, models};
    use AiWireFormat::{AnthropicMessages, GeminiStream, OpenAiChat};

    /// All of `bytes` read in chunks of `size`, and how it ended.
    fn read(wire: AiWireFormat, bytes: &[u8], size: usize) -> (String, Result<Ending, AiError>) {
        let mut decoder = AnswerDecoder::new(wire);
        let mut text = String::new();
        for chunk in bytes.chunks(size.max(1)) {
            let part = decoder.push(chunk);
            text.push_str(&part.text);
            if let Some(over) = part.over {
                return (text, over);
            }
        }
        let part = decoder.finish();
        text.push_str(&part.text);
        (text, part.over.expect("the bytes have ended"))
    }

    fn reads(wire: AiWireFormat, bytes: &str, text: &str, ending: Result<Ending, AiError>) {
        for size in [1, 2, 3, 7, bytes.len()] {
            assert_eq!(
                read(wire, bytes.as_bytes(), size),
                (text.to_owned(), ending.clone()),
                "{wire:?} in chunks of {size}: {bytes}"
            );
        }
    }

    #[test]
    fn each_service_is_asked_as_it_wants() {
        let registry = ProviderRegistry::default();
        let messages = [
            (Side::User, "a".to_owned()),
            (Side::Service, "b".to_owned()),
            (Side::User, "c".to_owned()),
        ];
        let ask = |id| {
            let service = registry.get(id).and_then(|s| s.ai()).unwrap();
            let key = service.key.map(|_| "key-1234");
            let r = request(&service, key, &messages);
            assert_eq!((r.method, r.credentials), (Method::Post, Credentials::Omit));
            assert!(
                !r.idempotent,
                "asked again by itself, it would be paid for twice"
            );
            // The key is in one header, and nowhere else.
            let body = String::from_utf8(r.body).unwrap();
            assert!(!r.url.contains("key-1234") && !body.contains("key-1234"));
            let keys: Vec<_> = r
                .headers
                .iter()
                .filter(|(_, v)| v.contains("key-1234"))
                .cloned()
                .collect();
            let header = |name: &str| {
                let of = |(n, v): &(String, String)| (n == name).then(|| v.clone());
                r.headers.iter().find_map(of)
            };
            assert_eq!(header("content-type").unwrap(), "application/json");
            let version = header("anthropic-version");
            let body: Value = serde_json::from_str(&body).unwrap();
            (r.url, keys, version, body)
        };
        let of = |name: &str, value: &str| vec![(name.to_owned(), value.to_owned())];
        let chat = json!([
            {"role": "user", "content": "a"},
            {"role": "assistant", "content": "b"},
            {"role": "user", "content": "c"},
        ]);
        assert_eq!(
            ask(ProviderId::Claude),
            (
                "https://api.anthropic.com/v1/messages".to_owned(),
                of("x-api-key", "key-1234"),
                Some("2026-10-21".to_owned()),
                json!({
                    "model": models::CLAUDE,
                    "max_tokens": 64_000,
                    "stream": true,
                    "messages": chat,
                }),
            )
        );
        assert_eq!(
            ask(ProviderId::ChatGpt),
            (
                "https://api.openai.com/v1/chat/completions".to_owned(),
                of("authorization", "Bearer key-1234"),
                None,
                json!({"model": models::CHATGPT, "stream": true, "messages": chat}),
            )
        );
        assert_eq!(
            ask(ProviderId::Local),
            (
                "http://127.0.0.1:11434/v1/chat/completions".to_owned(),
                vec![],
                None,
                json!({"model": models::LOCAL, "stream": true, "messages": chat}),
            )
        );
        assert_eq!(
            ask(ProviderId::Gemini),
            (
                format!(
                    "https://generativelanguage.googleapis.com/v1beta/models/{}:streamGenerateContent?alt=sse",
                    models::GEMINI
                ),
                of("x-goog-api-key", "key-1234"),
                None,
                json!({"contents": [
                    {"role": "user", "parts": [{"text": "a"}]},
                    {"role": "model", "parts": [{"text": "b"}]},
                    {"role": "user", "parts": [{"text": "c"}]},
                ]}),
            )
        );
    }

    #[test]
    fn each_service_s_answer_is_read_in_any_chunks() {
        let open_ai = "data: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\"},\"finish_reason\":null}]}\n\n\
             data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hé\"},\"finish_reason\":null}]}\n\n\
             : a comment\n\n\
             data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning\":\"hm\"},\"finish_reason\":null}]}\n\n\
             data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"llo\"},\"finish_reason\":null}]}\n\n\
             data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
             data: {\"choices\":[],\"usage\":{\"total_tokens\":3}}\n\n\
             data: [DONE]\n\n";
        reads(OpenAiChat, open_ai, "Héllo", Ok(Ending::Whole));
        reads(
            OpenAiChat,
            &open_ai.replace('\n', "\r\n"),
            "Héllo",
            Ok(Ending::Whole),
        );
        // The same as lines of JSON, the last without an end.
        reads(
            OpenAiChat,
            "{\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n{\"choices\":[{\"delta\":{\"content\":\"b\"},\"finish_reason\":\"length\"}]}",
            "ab",
            Ok(Ending::Length),
        );
        let anthropic = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"content\":[]}}\n\n\
             event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n\
             event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"hm\"}}\n\n\
             event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"H\"}}\n\n\
             event: ping\ndata: {\"type\":\"ping\"}\n\n\
             event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"é\"}}\n\n\
             event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"llo\"}}\n\n\
             event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n\
             event: later\ndata: {\"type\":\"an_event_added_later\"}\n\n\
             event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":12}}\n\n\
             event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
        reads(AnthropicMessages, anthropic, "Héllo", Ok(Ending::Whole));
        reads(
            GeminiStream,
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"hm\",\"thought\":true},{\"text\":\"Hé\"}],\"role\":\"model\"},\"index\":0}]}\r\n\r\n\
             data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"l\"}]},\"finishReason\":\"STOP\"}]}\r\n\r\n\
             data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"lo\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{}}\r\n\r\n",
            "Héllo",
            Ok(Ending::Whole),
        );
    }

    #[test]
    fn why_an_answer_stopped_is_told_from_its_end() {
        let open_ai = |reason: &str| {
            format!(
                "data: {{\"choices\":[{{\"delta\":{{\"content\":\"a\"}},\"finish_reason\":\"{reason}\"}}]}}\n\ndata: [DONE]\n\n"
            )
        };
        reads(OpenAiChat, &open_ai("length"), "a", Ok(Ending::Length));
        reads(
            OpenAiChat,
            &open_ai("content_filter"),
            "a",
            Err(AiError::Declined(None)),
        );
        let anthropic = |delta: &str| {
            format!(
                "data: {{\"type\":\"message_delta\",\"delta\":{{{delta}}}}}\n\ndata: {{\"type\":\"message_stop\"}}\n\n"
            )
        };
        for (delta, ending) in [
            ("\"stop_reason\":\"stop_sequence\"", Ok(Ending::Whole)),
            ("\"stop_reason\":\"max_tokens\"", Ok(Ending::Length)),
            (
                "\"stop_reason\":\"model_context_window_exceeded\"",
                Ok(Ending::Length),
            ),
            (
                "\"stop_reason\":\"refusal\",\"stop_details\":{\"type\":\"refusal\",\"category\":\"bio\"}",
                Err(AiError::Declined(Some("bio".into()))),
            ),
            (
                "\"stop_reason\":\"refusal\",\"stop_details\":null",
                Err(AiError::Declined(None)),
            ),
            ("\"stop_reason\":null", Ok(Ending::Whole)),
        ] {
            reads(AnthropicMessages, &anthropic(delta), "", ending);
        }
        let gemini = |event: &str| format!("data: {{{event}}}\n\n");
        for (event, ending) in [
            (
                "\"candidates\":[{\"finishReason\":\"MAX_TOKENS\"}]",
                Ok(Ending::Length),
            ),
            (
                "\"candidates\":[{\"finishReason\":\"SAFETY\"}]",
                Err(AiError::Declined(Some("SAFETY".into()))),
            ),
            (
                "\"promptFeedback\":{\"blockReason\":\"OTHER\"}",
                Err(AiError::Declined(Some("OTHER".into()))),
            ),
        ] {
            reads(GeminiStream, &gemini(event), "", ending);
        }
    }

    #[test]
    fn an_answer_that_stops_with_no_reason_was_cut() {
        for (wire, bytes) in [
            (OpenAiChat, ""),
            (OpenAiChat, "<html>sign in</html>\n"),
            (OpenAiChat, "data: {\"choices\":[{\"delta\":{}}]}\n\n"),
            (AnthropicMessages, "data: {\"type\":\"ping\"}\n\n"),
            (GeminiStream, "data: {\"candidates\":[]}\n\n"),
        ] {
            reads(wire, bytes, "", Err(AiError::Cut));
        }
    }

    #[test]
    fn an_event_that_is_an_error_ends_the_answer() {
        reads(
            AnthropicMessages,
            "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n",
            "",
            Err(AiError::Service(Some("Overloaded".into()))),
        );
        reads(
            OpenAiChat,
            "{\"error\":\"model runner has stopped\"}\n",
            "",
            Err(AiError::Service(Some("model runner has stopped".into()))),
        );
        reads(
            GeminiStream,
            "data: {\"error\":{\"code\":503}}\n\n",
            "",
            Err(AiError::Service(None)),
        );
        // One that says there is none is not.
        reads(
            OpenAiChat,
            "{\"error\":null,\"choices\":[{\"delta\":{\"content\":\"a\"},\"finish_reason\":\"stop\"}]}\n",
            "a",
            Ok(Ending::Whole),
        );
    }

    #[test]
    fn what_is_not_an_answer_ends_it() {
        let unreadable = |bytes: &[u8]| {
            let (_, over) = read(OpenAiChat, bytes, 4096);
            assert!(matches!(over, Err(AiError::Unreadable(_))), "{over:?}");
        };
        unreadable(b"data: {\"choices\":\n\n");
        unreadable(b"data: \xff\xfe\n\n");
        unreadable(format!("data: {}", "[".repeat(200)).as_bytes());
        // One line, and one event of many lines, past the bound: refused before it is held.
        let mut decoder = AnswerDecoder::new(OpenAiChat);
        let half = vec![b'a'; MAX_EVENT_BYTES / 2 + 1];
        assert_eq!(decoder.push(&half).over, None);
        assert!(decoder.push(&half).over.is_some());
        assert!(decoder.line.len() <= MAX_EVENT_BYTES);
        let line = [b"data: ", &[b'a'; 1000][..], b"\n"].concat();
        let mut decoder = AnswerDecoder::new(OpenAiChat);
        let lines = (0..)
            .find(|_| decoder.push(&line).over.is_some())
            .unwrap_or(0);
        assert!(lines <= MAX_EVENT_BYTES / 1000, "{lines}");
        assert!(decoder.data.len() <= MAX_EVENT_BYTES);
    }

    #[test]
    fn a_service_s_error_answer_is_read_for_its_message() {
        for (body, message) in [
            (
                "{\"type\":\"error\",\"error\":{\"type\":\"rate_limit_error\",\"message\":\"slow down\"}}",
                Some("slow down"),
            ),
            (
                "[{\"error\":{\"code\":400,\"message\":\"bad\"}}]",
                Some("bad"),
            ),
            ("{\"error\":\"no such model\"}", Some("no such model")),
            ("<html>", None),
            ("{}", None),
        ] {
            assert_eq!(error_message(body.as_bytes()).as_deref(), message);
        }
    }
}
