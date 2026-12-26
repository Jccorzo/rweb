//! A scripted server for the runtime's tests: canned and hand-fed responses by URL, frame
//! streams of guest pages and of a page's data, and an executor-free way to drive futures.

#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Wake, Waker};

use futures_core::Stream;
use rweb_protocol::frame::{Compressed, StreamFlags};
use rweb_protocol::payload::{GuestBytes, GuestInput, GuestModule, RouteHeader, ServerError};
use rweb_protocol::{CapabilityMask, Frame, FrameEncoder, http};
use rweb_runtime::transport::{
    Body, FetchError, FetchErrorKind, Fetcher, LocalFuture, Request, Response,
};

pub const ORIGIN: &str = "http://app.test";

/// A body a test feeds by hand.
#[derive(Clone, Default)]
pub struct Pipe(Rc<RefCell<PipeState>>);

#[derive(Default)]
pub struct PipeState {
    chunks: VecDeque<Vec<u8>>,
    closed: bool,
    broken: bool,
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

    /// The next read of it panics, as a fault in a fetcher would.
    pub fn breaks(&self) {
        let mut s = self.0.borrow_mut();
        s.broken = true;
        if let Some(w) = s.waker.take() {
            w.wake();
        }
    }

    /// Whether a response whose body it is, or one still to come, is held by anyone.
    pub fn wanted(&self) -> bool {
        Rc::strong_count(&self.0) > 1
    }

    fn body(&self) -> Body {
        Box::pin(PipeBody(self.clone()))
    }

    /// Resolves once something was fed into it, or it was closed.
    async fn fed(&self) {
        std::future::poll_fn(|cx| {
            let mut s = self.0.borrow_mut();
            if s.closed || !s.chunks.is_empty() {
                return Poll::Ready(());
            }
            s.waker = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }
}

struct PipeBody(Pipe);

impl Stream for PipeBody {
    type Item = Result<Vec<u8>, FetchError>;
    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let mut s = self.0.0.borrow_mut();
        assert!(!s.broken, "a fault in the fetcher");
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
    /// Whether its head is held back until the first of its body.
    pub awaited: bool,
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
            awaited: false,
        }
    }

    pub fn frames(bytes: &[u8]) -> Self {
        Self::full(200, http::MEDIA_FRAME, bytes)
    }

    /// A frame stream whose head is here, and whose body the test feeds through the returned pipe.
    pub fn fed() -> (Self, Pipe) {
        let body = Pipe::default();
        (
            Self {
                status: 200,
                headers: vec![("content-type".into(), http::MEDIA_FRAME.into())],
                body: body.clone(),
                awaited: false,
            },
            body,
        )
    }

    /// The same, but its head comes with the first bytes that are fed: with none of the body when those
    /// are none.
    pub fn awaited() -> (Self, Pipe) {
        let (mut answer, body) = Self::fed();
        answer.awaited = true;
        (answer, body)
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
            let a = found.ok_or_else(|| {
                let message = format!("no answer for {}", request.url);
                FetchError::new(FetchErrorKind::Other, message)
            })?;
            if a.awaited {
                a.body.fed().await;
            }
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

/// The module a guest stream announces unless a test says otherwise.
pub const MODULE: [u8; 32] = [7; 32];

/// A guest page's stream, by parts a test can feed one by one: the module's announcement and
/// the route header (`head`), the first frame (`frame`), the module's input (`input`), and the
/// module's bytes when the stream carries them, with the stream's end (`tail`).
pub struct GuestBytesParts {
    pub head: Vec<u8>,
    pub frame: Vec<u8>,
    pub input: Vec<u8>,
    pub tail: Vec<u8>,
}

impl GuestBytesParts {
    pub fn all(&self) -> Vec<u8> {
        [&self.head[..], &self.frame, &self.input, &self.tail].concat()
    }
}

/// What a guest page's stream holds.
pub struct GuestSpec {
    pub target: String,
    pub caps: CapabilityMask,
    /// The announcement, or none (a page the server offers no module for).
    pub module: Option<GuestModule>,
    pub frame: Option<Vec<u8>>,
    pub input: Option<Vec<u8>>,
    /// The module's bytes, carried after the input.
    pub bytes: Option<Vec<u8>>,
    pub error: Option<(u16, String)>,
}

impl GuestSpec {
    /// A page of route `target` whose module ([`MODULE`], at its address) starts with input
    /// `input`.
    pub fn page(target: &str) -> Self {
        Self {
            target: target.to_owned(),
            caps: CapabilityMask::EMPTY,
            module: Some(GuestModule {
                module: MODULE,
                size: 8,
                contract: rweb_view::guest::CONTRACT,
                level: rweb_view::vocab::LEVEL,
                bytes: GuestBytes::Address,
            }),
            frame: None,
            input: Some(b"input".to_vec()),
            bytes: None,
            error: None,
        }
    }

    /// The same, announcing `module` instead.
    pub fn module(mut self, module: GuestModule) -> Self {
        self.module = Some(module);
        self
    }

    /// The same, with no module announced.
    pub fn without_module(mut self) -> Self {
        self.module = None;
        self
    }

    /// The same, with first frame `bytes`.
    pub fn frame(mut self, bytes: &[u8]) -> Self {
        self.frame = Some(bytes.to_vec());
        self
    }

    /// The same, with no input: with a module, the stream ends before it (a stream the
    /// decoder refuses as truncated).
    pub fn without_input(mut self) -> Self {
        self.input = None;
        self
    }

    /// The same, carrying the module's `bytes` after the input (as raw bytes: the
    /// announcement says they follow, with their size, and its hash is theirs).
    pub fn streamed(mut self, bytes: &[u8]) -> Self {
        if let Some(m) = &mut self.module {
            m.module = rweb_runtime::guest::ModuleHash::of(bytes).0;
            m.size = bytes.len() as u32;
            m.bytes = GuestBytes::Stream;
        }
        self.bytes = Some(bytes.to_vec());
        self
    }

    pub fn caps(mut self, caps: CapabilityMask) -> Self {
        self.caps = caps;
        self
    }

    /// The same, failing on the server after the route header.
    pub fn error(mut self, status: u16, message: &str) -> Self {
        self.error = Some((status, message.to_owned()));
        self
    }

    pub fn encode(&self) -> GuestBytesParts {
        let mut enc = FrameEncoder::new(StreamFlags::NONE);
        if let Some(m) = &self.module {
            enc.push(&Frame::GuestModule(m.clone())).unwrap();
        }
        enc.push(&Frame::RouteHeader(RouteHeader {
            target: self.target.clone(),
            capabilities: self.caps,
        }))
        .unwrap();
        let head = enc.take_bytes();
        if let Some((status, message)) = &self.error {
            enc.push(&Frame::ServerError(ServerError {
                status: *status,
                message: message.clone(),
            }))
            .unwrap();
            let tail = [enc.take_bytes(), enc.finish().unwrap()].concat();
            return GuestBytesParts {
                head,
                frame: Vec::new(),
                input: Vec::new(),
                tail,
            };
        }
        if let Some(f) = &self.frame {
            enc.push(&Frame::FirstFrame(compress(f))).unwrap();
        }
        let frame = enc.take_bytes();
        if let Some(i) = &self.input {
            enc.push(&Frame::GuestInput(GuestInput { input: i.clone() }))
                .unwrap();
        }
        let input = enc.take_bytes();
        if self.input.is_none() && self.module.is_some() {
            // A writer that stops before the input: the stream ends there.
            return GuestBytesParts {
                head,
                frame,
                input,
                tail: Vec::new(),
            };
        }
        if let Some(b) = &self.bytes {
            enc.push(&Frame::GuestBytes(compress(b))).unwrap();
        }
        let tail = [enc.take_bytes(), enc.finish().unwrap()].concat();
        GuestBytesParts {
            head,
            frame,
            input,
            tail,
        }
    }
}

/// `bytes`, zstd-compressed as a frame carries them.
pub fn compress(bytes: &[u8]) -> Compressed {
    Compressed {
        uncompressed_len: bytes.len() as u32,
        bytes: zstd::bulk::compress(bytes, 3).unwrap(),
    }
}

/// A page-data answer for route `target`: its route header and `data`.
pub fn data_page(target: &str, data: &rweb::data::PageData) -> Vec<u8> {
    let mut enc = FrameEncoder::new(StreamFlags::PAGE_DATA);
    enc.push(&Frame::RouteHeader(RouteHeader {
        target: target.to_owned(),
        capabilities: CapabilityMask::EMPTY,
    }))
    .unwrap();
    let c = compress(&data.encode().unwrap());
    enc.push(&match data {
        rweb::data::PageData::Document(_) => Frame::Document(c),
        rweb::data::PageData::Scene(_) => Frame::Scene(c),
    })
    .unwrap();
    let mut bytes = enc.take_bytes();
    bytes.extend(enc.finish().unwrap());
    bytes
}

/// A content page's answer for route `target`, in its parts: the stream's start with the route
/// header, then `doc` cut after each number of blocks in `cuts` (and at its end), then that this
/// is all of it.
pub fn content_parts(target: &str, doc: &rweb::doc::Document, cuts: &[usize]) -> Vec<Vec<u8>> {
    let content = rweb::doc::content::Content::new(doc).unwrap();
    let mut enc = FrameEncoder::new(StreamFlags::PAGE_DATA);
    let mut parts = Vec::new();
    let mut part = |enc: &mut FrameEncoder, frame: Frame| {
        enc.push(&frame).unwrap();
        parts.push(enc.take_bytes());
    };
    part(
        &mut enc,
        Frame::RouteHeader(RouteHeader {
            target: target.to_owned(),
            capabilities: CapabilityMask::EMPTY,
        }),
    );
    let mut from = 0;
    for to in cuts.iter().copied().chain([content.blocks()]) {
        let bytes = match from {
            0 => content.first(to),
            _ => content.more(from, to),
        };
        part(&mut enc, Frame::Content(compress(bytes)));
        from = to;
    }
    part(&mut enc, Frame::ContentEnd);
    parts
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

#[derive(Default)]
struct Asked(AtomicBool);

impl Wake for Asked {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Polls `f` for as long as it only lets the thread go, asking to be polled again: until it
/// completes, or waits for something. Returns its output if it completed.
pub fn poll_on<F: Future + Unpin>(f: &mut F) -> Option<F::Output> {
    let asked = Arc::new(Asked::default());
    let waker = Waker::from(asked.clone());
    let mut cx = Context::from_waker(&waker);
    for _ in 0..10_000 {
        if let Poll::Ready(v) = Pin::new(&mut *f).poll(&mut cx) {
            return Some(v);
        }
        if !asked.0.swap(false, Ordering::SeqCst) {
            return None;
        }
    }
    panic!("the future asks to be polled again without end");
}
