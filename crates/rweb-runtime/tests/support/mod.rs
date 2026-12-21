//! A scripted server for the runtime's tests: canned and hand-fed responses by URL, frame
//! streams built from module sources or from a page's data, and an executor-free way to drive
//! futures.

#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use futures_core::Stream;
use rweb_protocol::frame::{Compressed, StreamFlags};
use rweb_protocol::payload::{
    BundleItem, CodeBundle, EntryPoint, ManifestItem, ModuleManifest, RouteHeader, ServerError,
};
use rweb_protocol::{CapabilityMask, Frame, FrameEncoder, SymbolHash, http};
use rweb_runtime::transport::{Body, FetchError, Fetcher, LocalFuture, Request, Response};

pub const ORIGIN: &str = "http://app.test";

/// A body a test feeds by hand.
#[derive(Clone, Default)]
pub struct Pipe(Rc<RefCell<PipeState>>);

#[derive(Default)]
pub struct PipeState {
    chunks: VecDeque<Vec<u8>>,
    closed: bool,
    waker: Option<Waker>,
}

impl Pipe {
    pub fn push(&self, bytes: &[u8]) {
        let mut s = self.0.borrow_mut();
        s.chunks.push_back(bytes.to_vec());
        if let Some(w) = s.waker.take() {
            w.wake();
        }
    }

    pub fn close(&self) {
        let mut s = self.0.borrow_mut();
        s.closed = true;
        if let Some(w) = s.waker.take() {
            w.wake();
        }
    }

    fn body(&self) -> Body {
        Box::pin(PipeBody(self.clone()))
    }
}

struct PipeBody(Pipe);

impl Stream for PipeBody {
    type Item = Result<Vec<u8>, FetchError>;
    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let mut s = self.0.0.borrow_mut();
        if let Some(c) = s.chunks.pop_front() {
            return Poll::Ready(Some(Ok(c)));
        }
        if s.closed {
            return Poll::Ready(None);
        }
        s.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

pub struct Answer {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Pipe,
}

impl Answer {
    pub fn full(status: u16, content_type: &str, bytes: &[u8]) -> Self {
        let body = Pipe::default();
        body.push(bytes);
        body.close();
        Self {
            status,
            headers: vec![("content-type".into(), content_type.into())],
            body,
        }
    }

    pub fn frames(bytes: &[u8]) -> Self {
        Self::full(200, http::MEDIA_FRAME, bytes)
    }

    /// A frame stream whose body the test feeds through the returned pipe.
    pub fn fed() -> (Self, Pipe) {
        let body = Pipe::default();
        (
            Self {
                status: 200,
                headers: vec![("content-type".into(), http::MEDIA_FRAME.into())],
                body: body.clone(),
            },
            body,
        )
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
}

/// Each path with its queue of answers.
type Queues = Vec<(String, VecDeque<Answer>)>;

/// Answers each URL from its queue; a URL with a sticky answer repeats it. Records requests.
#[derive(Clone, Default)]
pub struct Server {
    queues: Rc<RefCell<Queues>>,
    pub requests: Rc<RefCell<Vec<Request>>>,
}

impl Server {
    pub fn answer(&self, path: &str, answer: Answer) {
        self.answer_url(&format!("{ORIGIN}{path}"), answer);
    }

    /// Answers an absolute URL (another origin).
    pub fn answer_url(&self, url: &str, answer: Answer) {
        let url = url.to_owned();
        let mut q = self.queues.borrow_mut();
        match q.iter_mut().find(|(u, _)| *u == url) {
            Some((_, v)) => v.push_back(answer),
            None => q.push((url, VecDeque::from([answer]))),
        }
    }

    pub fn requests_to(&self, path: &str) -> usize {
        let url = format!("{ORIGIN}{path}");
        self.requests
            .borrow()
            .iter()
            .filter(|r| r.url == url)
            .count()
    }
}

impl Fetcher for Server {
    fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
        self.requests.borrow_mut().push(request.clone());
        let found = self
            .queues
            .borrow_mut()
            .iter_mut()
            .find(|(u, _)| *u == request.url)
            .and_then(|(_, q)| q.pop_front());
        Box::pin(async move {
            let a = found.ok_or_else(|| FetchError(format!("no answer for {}", request.url)))?;
            Ok(Response {
                reused: None,
                url: request.url,
                status: a.status,
                headers: a.headers,
                body: a.body.body(),
            })
        })
    }
}

/// A page stream's parts, encoded separately so a test can feed them one by one.
pub struct PageBytes {
    pub head: Vec<u8>,
    pub code: Vec<u8>,
    pub props: Vec<u8>,
}

impl PageBytes {
    pub fn all(&self) -> Vec<u8> {
        let mut v = self.head.clone();
        v.extend_from_slice(&self.code);
        v.extend_from_slice(&self.props);
        v
    }
}

/// Module items: each module's source is split at lines starting `// item` so items can be
/// shared and cached separately; a module without such lines is one item.
pub fn items_of(source: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut cur = String::new();
    for line in source.lines() {
        if line.starts_with("// item") && !cur.is_empty() {
            items.push(cur.trim_end_matches('\n').to_owned());
            cur.clear();
        }
        cur.push_str(line);
        cur.push('\n');
    }
    if !cur.is_empty() {
        items.push(cur.trim_end_matches('\n').to_owned());
    }
    items
}

pub struct PageSpec<'a> {
    pub target: &'a str,
    pub entry: Option<(&'a str, &'a str)>,
    pub caps: CapabilityMask,
    pub modules: &'a [(&'a str, &'a str)],
    /// Items the client is believed to hold (not bundled).
    pub cached: &'a [SymbolHash],
    pub props: Option<Vec<u8>>,
    pub flags: StreamFlags,
    pub error: Option<(u16, &'a str)>,
}

impl<'a> PageSpec<'a> {
    pub fn page(
        target: &'a str,
        entry: (&'a str, &'a str),
        modules: &'a [(&'a str, &'a str)],
    ) -> Self {
        Self {
            target,
            entry: Some(entry),
            caps: CapabilityMask::EMPTY,
            modules,
            cached: &[],
            props: None,
            flags: StreamFlags::NONE,
            error: None,
        }
    }

    pub fn props(mut self, bytes: Vec<u8>) -> Self {
        self.props = Some(bytes);
        self
    }

    pub fn caps(mut self, caps: CapabilityMask) -> Self {
        self.caps = caps;
        self
    }

    pub fn cached(mut self, hashes: &'a [SymbolHash]) -> Self {
        self.cached = hashes;
        self
    }

    pub fn error(mut self, status: u16, message: &'a str) -> Self {
        self.error = Some((status, message));
        self
    }

    pub fn encode(&self) -> PageBytes {
        let mut manifests = Vec::new();
        let mut bundle = CodeBundle::default();
        for (name, source) in self.modules {
            let mut items = Vec::new();
            for item in items_of(source) {
                let b = BundleItem::new(item);
                let bundled = !self.cached.contains(&b.hash);
                items.push(ManifestItem {
                    hash: b.hash,
                    bundled,
                });
                if bundled && !bundle.items.iter().any(|i| i.hash == b.hash) {
                    bundle.items.push(b);
                }
            }
            manifests.push(ModuleManifest {
                name: (*name).to_owned(),
                items,
            });
        }
        let header = RouteHeader {
            target: self.target.to_owned(),
            entry: self.entry.map(|(m, f)| EntryPoint {
                module: m.to_owned(),
                function: f.to_owned(),
            }),
            capabilities: self.caps,
            modules: manifests,
        };
        let mut enc = FrameEncoder::new(self.flags);
        enc.push(&Frame::RouteHeader(header)).unwrap();
        let head = enc.take_bytes();
        let mut code = Vec::new();
        if !bundle.items.is_empty() {
            let raw = bundle.encode();
            enc.push(&Frame::CodeBundle(Compressed {
                uncompressed_len: raw.len() as u32,
                bytes: zstd::encode_all(&raw[..], 3).unwrap(),
            }))
            .unwrap();
            code = enc.take_bytes();
        }
        let mut props = Vec::new();
        if let Some((status, message)) = self.error {
            enc.push(&Frame::ServerError(ServerError {
                status,
                message: message.to_owned(),
            }))
            .unwrap();
            props = enc.take_bytes();
        } else if let Some(p) = &self.props {
            enc.push(&Frame::InitialProps(p.clone())).unwrap();
            props = enc.take_bytes();
        }
        props.extend(enc.finish().unwrap());
        PageBytes { head, code, props }
    }
}

/// A page-data answer for route `target`: its route header and `data` (what a runtime that
/// draws data asks for).
pub fn data_page(target: &str, data: &rweb::data::PageData) -> Vec<u8> {
    let mut enc = FrameEncoder::new(StreamFlags::PAGE_DATA);
    enc.push(&Frame::RouteHeader(RouteHeader {
        target: target.to_owned(),
        entry: Some(EntryPoint {
            module: "m".into(),
            function: "page".into(),
        }),
        capabilities: CapabilityMask::EMPTY,
        modules: Vec::new(),
    }))
    .unwrap();
    let raw = data.encode().unwrap();
    let c = Compressed {
        uncompressed_len: raw.len() as u32,
        bytes: zstd::encode_all(&raw[..], 3).unwrap(),
    };
    enc.push(&match data {
        rweb::data::PageData::Document(_) => Frame::Document(c),
        rweb::data::PageData::Scene(_) => Frame::Scene(c),
    })
    .unwrap();
    let mut bytes = enc.take_bytes();
    bytes.extend(enc.finish().unwrap());
    bytes
}

pub fn hash_of(item: &str) -> SymbolHash {
    SymbolHash::of(item.as_bytes())
}

/// Polls `f` to completion without an executor: every future in these tests is woken by the
/// test itself, so a pending future here is a bug (it panics instead of hanging).
pub fn run<F: Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    for _ in 0..10_000 {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
    panic!("the future did not complete: something waits on input the test never sends");
}

/// Polls `f` once; returns its output if it completed.
pub fn poll_once<F: Future + Unpin>(f: &mut F) -> Option<F::Output> {
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    match Pin::new(f).poll(&mut cx) {
        Poll::Ready(v) => Some(v),
        Poll::Pending => None,
    }
}
