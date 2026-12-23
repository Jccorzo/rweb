//! What a server of server-driven pages answers, whatever it is written in: the exchanges of
//! `crates/rweb-protocol/vectors/server-driven.json`, taken with a server that listens on a
//! port. The file says what each of its parts means.

use std::collections::BTreeMap;

use http_body_util::BodyExt;
use hyper::body::Incoming;
use rweb_protocol::frame::{Frame, FrameDecoder, FrameLimits};
use rweb_protocol::server_page::MEDIA_OUTPUT;
use rweb_view::guest::answer::{AnswerLimits, AnswerReader, AnswerRecord, ended};
use rweb_view::guest::decode_output;
use rweb_view::{BatchKind, Limits, Op, Tree, decode};
use serde::Deserialize;
use serde::de::IgnoredAny;
use tokio::io::AsyncWriteExt;

const FILE: &str = include_str!("../../../../crates/rweb-protocol/vectors/server-driven.json");

// ---- the file -----------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(rename = "about")]
    _about: IgnoredAny,
    #[serde(rename = "page")]
    _page: IgnoredAny,
    exchanges: Vec<Exchange>,
    watched: Watched,
}

/// The exchanges of a page that changes with no event of its user.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Watched {
    #[serde(rename = "about")]
    _about: IgnoredAny,
    #[serde(rename = "page")]
    _page: IgnoredAny,
    exchanges: Vec<Exchange>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exchange {
    name: String,
    #[serde(default, rename = "about")]
    _about: IgnoredAny,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    name: String,
    #[serde(default, rename = "about")]
    _about: IgnoredAny,
    /// Whose step it is, of an exchange with several clients.
    #[serde(default)]
    client: String,
    /// `None` for a step that reads an answer that was left.
    request: Option<Request>,
    /// The name under which the rest of the answer is left.
    leaves: Option<String>,
    /// The answer that is read to its end.
    reads: Option<String>,
    /// `None` for a request that is cut short.
    answer: Option<Answer>,
    #[serde(default)]
    shows: Vec<String>,
    #[serde(default)]
    lacks: Vec<String>,
    #[serde(default)]
    untouched: Vec<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    #[serde(default)]
    body: Body,
    #[serde(default)]
    cut: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Body {
    Bytes(String),
    Parts(Vec<Part>),
}

impl Default for Body {
    fn default() -> Self {
        Self::Parts(Vec::new())
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Part {
    Bytes(String),
    Repeat { repeat: String, times: usize },
}

fn unhex(s: &str) -> Vec<u8> {
    assert!(s.len().is_multiple_of(2), "{s}");
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hexadecimal"))
        .collect()
}

impl Body {
    fn bytes(&self) -> Vec<u8> {
        match self {
            Self::Bytes(hex) => unhex(hex),
            Self::Parts(parts) => parts
                .iter()
                .flat_map(|p| match p {
                    Part::Bytes(hex) => unhex(hex),
                    Part::Repeat { repeat, times } => unhex(repeat).repeat(*times),
                })
                .collect(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    status: u16,
    #[serde(default)]
    headers: Vec<(String, String)>,
    /// `None` for an answer that is not one of the exchange.
    records: Option<Vec<Record>>,
    /// Whether it stops before its last record.
    #[serde(default)]
    cut: bool,
    #[serde(default)]
    page: bool,
    #[serde(default)]
    busy: bool,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Record {
    Plain(Plain),
    Ended { ended: Why, message: Option<String> },
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Plain {
    Output,
    Snapshot,
    Quiet,
    Busy,
    Watching,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Why {
    Failed,
    Refused,
    Broken,
    Evicted,
}

impl Record {
    /// Whether `got` is the record the file says.
    fn is(&self, got: &AnswerRecord) -> bool {
        match (self, got) {
            (Self::Plain(Plain::Output), AnswerRecord::Output(o)) => batch(o).is_some(),
            (Self::Plain(Plain::Snapshot), AnswerRecord::Output(o)) => {
                batch(o).is_some_and(|(kind, _)| kind == BatchKind::Snapshot)
            }
            (Self::Plain(Plain::Quiet), AnswerRecord::End { busy }) => !busy,
            (Self::Plain(Plain::Busy), AnswerRecord::End { busy }) => *busy,
            (Self::Plain(Plain::Watching), AnswerRecord::Watching) => true,
            (
                Self::Ended { ended, message },
                AnswerRecord::Ended {
                    kind,
                    message: said,
                },
            ) => {
                let why = match ended {
                    Why::Failed => ended::FAILED,
                    Why::Refused => ended::REFUSED,
                    Why::Broken => ended::BROKEN,
                    Why::Evicted => ended::EVICTED,
                };
                why == *kind && message.as_ref().is_none_or(|m| m == said)
            }
            _ => false,
        }
    }
}

fn batch(output: &[u8]) -> Option<(BatchKind, Vec<u8>)> {
    decode_output(output, 64).expect("an output").batch
}

// ---- a client -----------------------------------------------------------------------------

/// One client of an exchange: the token of the page it loaded, that page's tree, the nodes the
/// patches of the last answer it read wrote to, and the answers it has not read to their end.
#[derive(Default)]
struct Client {
    token: String,
    tree: Tree,
    written: Vec<u32>,
    left: BTreeMap<String, Head>,
}

/// An answer's status and headers, and the rest of it as it comes.
type Head = (u16, Vec<(String, String)>, Incoming);

/// The rest of an answer, to its end or to where it stops.
async fn rest(mut body: Incoming) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(Ok(frame)) = body.frame().await {
        if let Some(data) = frame.data_ref() {
            out.extend_from_slice(data);
        }
    }
    out
}

impl Client {
    fn headers(&self, request: &Request) -> Vec<(String, String)> {
        request
            .headers
            .iter()
            .map(|(k, v)| (k.clone(), v.replace("{token}", &self.token)))
            .collect()
    }

    /// Takes `step` with the server at `addr`: what is not as the file says.
    async fn take(&mut self, addr: &str, step: &Step) -> Vec<String> {
        let mut plain = false;
        let (status, got, body) = if let Some(request) = &step.request {
            let headers = self.headers(request);
            let Request {
                method, path, body, ..
            } = request;
            let body = body.bytes();
            if step.answer.is_none() {
                assert!(request.cut, "a request without an answer is cut short");
                cut(addr, method, path, &headers, &body).await;
                return Vec::new();
            }
            plain = headers
                .iter()
                .any(|(k, v)| k.eq_ignore_ascii_case("accept") && v.contains("frames=plain"));
            super::begin(addr, method, path, headers, body).await
        } else {
            let left = step.reads.as_ref().expect("a request, or `reads`");
            self.left.remove(left).expect("an answer that was left")
        };
        let says = step.answer.as_ref().expect("what the answer is");
        let mut wrong = Vec::new();
        let has = |name: &str, value: &str| {
            got.iter()
                .any(|(k, v)| k.eq_ignore_ascii_case(name) && v == value)
        };
        if status != says.status {
            wrong.push(format!("status {status}, not {}", says.status));
        }
        for (name, value) in &says.headers {
            if !has(name, value) {
                wrong.push(format!("no `{name}: {value}`"));
            }
        }
        if status != says.status {
            // The body is another answer's.
            return wrong;
        }
        if let Some(name) = &step.leaves {
            self.left.insert(name.clone(), (status, got, body));
        } else {
            let output = has("content-type", MEDIA_OUTPUT) && has("cache-control", "no-store");
            wrong.extend(self.read(says, output, &rest(body).await, plain));
        }
        let texts: Vec<&str> = self
            .tree
            .walk()
            .filter_map(|(_, node, _)| node.text())
            .collect();
        for text in &step.shows {
            if !texts.contains(&text.as_str()) {
                wrong.push(format!("no text {text:?} in {texts:?}"));
            }
        }
        for text in &step.lacks {
            if texts.contains(&text.as_str()) {
                wrong.push(format!("the text {text:?}"));
            }
        }
        for node in &step.untouched {
            if self.written.contains(node) {
                wrong.push(format!("node {node} was written to"));
            }
        }
        wrong
    }

    /// Takes in the whole of an answer, one of the exchange if `output`: what is not as the file
    /// says.
    fn read(&mut self, says: &Answer, output: bool, body: &[u8], plain: bool) -> Option<String> {
        if says.page {
            self.load(body, plain, says.busy);
        }
        if let Some(records) = &says.records {
            assert!(output, "the headers of an answer of the exchange");
            let (got, over) = self.apply(body);
            if over == says.cut {
                return Some(format!("{got:?}, and it was over: {over}"));
            }
            if got.len() != records.len() || !records.iter().zip(&got).all(|(r, g)| r.is(g)) {
                return Some(format!("{got:?}, not {records:?}"));
            }
        }
        None
    }

    /// Takes in a page's stream, asked for in `plain` frames or not, whose page is `busy` or not.
    fn load(&mut self, stream: &[u8], plain: bool, busy: bool) {
        let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
        let mut input = stream;
        let mut token = None;
        while let Some(f) = dec.feed(&mut input).expect("a valid stream") {
            match f {
                Frame::FirstFramePlain(raw) => {
                    assert!(plain, "a plain frame nobody asked for");
                    self.snapshot(&raw);
                }
                Frame::FirstFrame(c) => {
                    assert!(
                        !plain,
                        "a compressed frame for one who asked for plain ones"
                    );
                    let len = usize::try_from(c.uncompressed_len).expect("a size");
                    let raw = zstd::bulk::decompress(&c.bytes, len).expect("a zstd frame");
                    self.snapshot(&raw);
                }
                Frame::ServerPage(p) => {
                    assert_eq!(p.busy, busy, "whether the page is busy");
                    token = Some(p.token.as_str().to_owned());
                }
                _ => {}
            }
        }
        dec.finish().expect("a whole stream");
        self.token = token.expect("the page's token");
    }

    fn snapshot(&mut self, batch: &[u8]) {
        self.tree = Tree::new();
        self.tree
            .apply_snapshot(batch, &Limits::DEFAULT)
            .expect("a snapshot");
    }

    /// Takes in an answer of the exchange: its records, and whether its last is among them.
    fn apply(&mut self, answer: &[u8]) -> (Vec<AnswerRecord>, bool) {
        let mut reader = AnswerReader::new(AnswerLimits::DEFAULT);
        reader.feed(answer).expect("an answer");
        let mut records = Vec::new();
        self.written.clear();
        while let Some(record) = reader.next_record().expect("an answer") {
            if let AnswerRecord::Output(o) = &record {
                match batch(o) {
                    Some((BatchKind::Snapshot, b)) => self.snapshot(&b),
                    Some((BatchKind::Patch, b)) => {
                        let ops = decode(&b, &Limits::DEFAULT).expect("a patch");
                        self.written.extend(ops.iter().filter_map(|op| match op {
                            Op::Set { id, .. } | Op::Clear { id, .. } | Op::Text { id, .. } => {
                                Some(id.get())
                            }
                            _ => None,
                        }));
                        self.tree
                            .apply_patch(&b, &Limits::DEFAULT)
                            .expect("a patch");
                    }
                    None => {}
                }
            }
            records.push(record);
        }
        (records, reader.is_over())
    }
}

/// Sends a request whose connection ends one byte before its body does.
async fn cut(addr: &str, method: &str, path: &str, headers: &[(String, String)], body: &[u8]) {
    let (_, sent) = body.split_last().expect("a body to cut short");
    let mut head = format!("{method} {path} HTTP/1.1\r\n");
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    let mut tcp = tokio::net::TcpStream::connect(addr)
        .await
        .expect("connects");
    tcp.write_all(head.as_bytes()).await.expect("sent");
    tcp.write_all(sent).await.expect("sent");
    tcp.shutdown().await.expect("closed");
}

/// Takes every exchange of the file with the server at `addr`: what is not as the file says.
pub fn unlike(rt: &tokio::runtime::Runtime, addr: &str) -> Vec<String> {
    let file: File = serde_json::from_str(FILE).expect("the exchanges");
    let mut wrong = Vec::new();
    for exchange in file.exchanges.iter().chain(&file.watched.exchanges) {
        let mut clients = BTreeMap::<&str, Client>::new();
        for step in &exchange.steps {
            let client = clients.entry(&step.client).or_default();
            let said = rt.block_on(client.take(addr, step));
            wrong.extend(
                said.into_iter()
                    .map(|w| format!("{}: {}: {w}", exchange.name, step.name)),
            );
        }
    }
    wrong
}
