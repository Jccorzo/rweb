//! Guest pages in a browser tab without a window, against the orders example's real server on
//! a loopback port, over the browser's network thread, with the real guest engine: the actions
//! page run as its guest, the module fetched while the page's props are held back, the page's
//! code never kept, the module's bytes kept on disk for the next process (and refetched when
//! they fail the check), each way a guest can fail to run (its first frame left, not
//! interactive, its clicks dropped, a reload starting over), a tab closed, navigated or stopped
//! while its module is fetched or compiled, the reload a `stale` answer starts (once per
//! module), a guest that stops after it ran, its log lines in the console, and the server's
//! first frame: shown before the module arrives, taken over by the guest, its clicks delivered
//! once or dropped, and gone with a navigation or a close; and the same frame fetched ahead,
//! shown at the click before any answer; and the two modules of the example: each page run by its
//! own, a link from a page of one to a page of the other, tabs that need one module at once sharing
//! its fetch and its compile, a failure they shared tried again, and a deployment that changes one
//! module leaving the other's pages alone.

#[allow(dead_code)]
#[path = "../../../examples/orders/tests/support/mod.rs"]
mod support;

use std::cell::Cell;
use std::future::Future;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use rweb_browser::address::Security;
use rweb_browser::devtools::Snapshot;
use rweb_browser::embedder::BrowserEmbedder;
use rweb_browser::guest::{FramePhase, GuestPhase, GuestStep, TakenBy, Takeover};
use rweb_browser::net::ThreadedFetcher;
use rweb_browser::page::PageFrame;
use rweb_browser::tab::PageOutput;
use rweb_browser::tab::{BrowserTab, LoadState, Nav, PageView, Producer, Tasks};
use rweb_browser::urlbar::Label;
use rweb_guest::WasmtimeEngine;
use rweb_runtime::RuntimeLimits;
use rweb_runtime::ahead::AheadLimits;
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::native::NativeConfig;
use rweb_runtime::tab::TabState;
use rweb_runtime::transport::LocalFuture;
use rweb_server::guest::GuestModule;
use rweb_server::http::{Server, ServerConfig};
use rweb_view::behaviour::Keystroke;
use rweb_view::guest::section::Description;
use rweb_view::{Action, NodeId};
use support::{built_again, example_modules, fulfillment_module, orders_module};
use tower::ServiceExt;

const ACTIONS: &str = "/orders/1/actions";

// ---- driving futures ------------------------------------------------------------------------

struct Unpark(std::thread::Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Polls `f` on this thread, parking between wakes, until it resolves or `until` holds while it
/// is pending (then `None`). The deadline is a deadlock guard only.
fn poll_until<T>(f: &mut LocalFuture<T>, mut until: impl FnMut() -> bool) -> Option<T> {
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return Some(v);
        }
        if until() {
            return None;
        }
        assert!(Instant::now() < deadline, "deadlock guard: nothing moved");
        std::thread::park_timeout(Duration::from_secs(1));
    }
}

fn block_on<T>(f: impl Future<Output = T> + 'static) -> T {
    let mut f: LocalFuture<T> = Box::pin(f);
    poll_until(&mut f, || false).expect("it resolves")
}

// ---- the server -----------------------------------------------------------------------------

/// What the server answers at the module endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModuleAnswer {
    /// The module.
    Serve,
    /// `404`.
    NotFound,
    /// The module with its last byte changed.
    Corrupt,
    /// `404` to the first module request, the module to the others.
    NotFoundFirst,
    /// The head of an answer, and then the connection breaks.
    Broken,
}

/// A door the server's answers wait at until the test opens it.
#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    opened: tokio::sync::Notify,
}

impl Gate {
    fn closed() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn opened() -> Arc<Self> {
        let g = Self::closed();
        g.open();
        g
    }

    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.opened.notify_waiters();
    }

    fn close(&self) {
        *self.open.lock().unwrap() = false;
    }

    async fn pass(&self) {
        loop {
            let opened = self.opened.notified();
            if *self.open.lock().unwrap() {
                return;
            }
            opened.await;
        }
    }
}

/// What the server saw, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seen {
    /// A request for the module.
    Module,
    /// The rest of the actions page's stream (its first frame, input and props) went out.
    Props,
    /// The module's bytes went out in the actions page's stream, after its input.
    Bytes,
    /// A server function call.
    Call,
}

/// A request's path and its `X-Rweb-Guests` value.
type Asked = (String, Option<String>);

/// What the server does to the module's bytes in the actions page's stream (its last chunk,
/// the `GUEST_BYTES_ZSTD` frame).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StreamBytes {
    /// Sends them as they are.
    Serve,
    /// Sends another module's bytes (one byte changed), compressed, of the same size.
    WrongHash,
    /// Sends one byte more than announced (and says so in the frame).
    WrongSize,
    /// Sends a payload that is not zstd.
    Garbage,
    /// Says they decompress to more than a frame may hold.
    OverLimit,
    /// Ends the stream before them.
    Cut,
    /// Ends the stream halfway through them.
    CutInside,
}

/// The `GUEST_BYTES_ZSTD` frame `chunk` as `mode` makes it (`None`: not sent).
fn mangle(chunk: &[u8], mode: StreamBytes) -> Option<Vec<u8>> {
    const HEADER: usize = rweb_protocol::frame::FRAME_HEADER_LEN;
    let declared = u32::from_le_bytes(chunk[1..5].try_into().unwrap());
    let raw = || zstd::decode_all(&chunk[HEADER..]).unwrap();
    let frame = |declared: u32, payload: &[u8]| {
        let mut out = vec![chunk[0]];
        out.extend_from_slice(&declared.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        out
    };
    match mode {
        StreamBytes::Serve => Some(chunk.to_vec()),
        StreamBytes::WrongHash => {
            let mut bytes = raw();
            bytes[100] ^= 0xFF;
            Some(frame(declared, &zstd::encode_all(&bytes[..], 3).unwrap()))
        }
        StreamBytes::WrongSize => {
            let mut bytes = raw();
            bytes.push(0);
            Some(frame(
                declared + 1,
                &zstd::encode_all(&bytes[..], 3).unwrap(),
            ))
        }
        StreamBytes::Garbage => Some(frame(declared, &[0xAB; 64])),
        StreamBytes::OverLimit => Some(frame(
            rweb_protocol::frame::MAX_FRAME_BYTES + 1,
            &chunk[HEADER..],
        )),
        StreamBytes::Cut => None,
        StreamBytes::CutInside => Some(chunk[..chunk.len() / 2].to_vec()),
    }
}

/// What the actions page's stream does after its first chunk (the stream header, the module's
/// announcement and the route header).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StreamRest {
    /// Goes on as the server wrote it.
    Serve,
    /// Ends there: the stream is cut short.
    Cut,
    /// A `SERVER_ERROR` frame (`500`), then the end.
    ServerError,
    /// The connection dies there.
    Reset,
    /// The whole stream says it is of protocol major 1.
    OtherMajor,
}

/// The rest of a body after its first chunk waits at `gate`: the actions page's first chunk
/// (the module's announcement, the route header and the code) goes at once, its props when
/// the test lets them.
struct Rest(tokio::sync::mpsc::Receiver<Result<axum::body::Bytes, axum::Error>>);

impl futures_core::Stream for Rest {
    type Item = Result<axum::body::Bytes, axum::Error>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

/// The example's server on a loopback port, whose app can be swapped, whose module endpoint
/// can be told to fail or to wait, and whose actions page can hold its props back.
struct Served {
    _rt: tokio::runtime::Runtime,
    origin: String,
    app: Arc<Mutex<axum::Router>>,
    answer: Arc<Mutex<ModuleAnswer>>,
    /// The module's answers wait here.
    module_gate: Arc<Gate>,
    /// The actions page's props wait here.
    props_gate: Arc<Gate>,
    /// The module's bytes in the actions page's stream wait here.
    bytes_gate: Arc<Gate>,
    /// Server function calls wait here.
    call_gate: Arc<Gate>,
    /// What happens to them.
    bytes: Arc<Mutex<StreamBytes>>,
    /// What the actions page's stream does after its first chunk.
    rest: Arc<Mutex<StreamRest>>,
    /// Every request's path and `X-Rweb-Guests` value, in order.
    requests: Arc<Mutex<Vec<Asked>>>,
    seen: Arc<Mutex<Vec<Seen>>>,
    /// Notified when a module request is noted in `seen`, and when one passed the gate.
    seen_changed: Arc<std::sync::Condvar>,
    /// How many module requests passed `module_gate` (counted under `seen`'s lock).
    modules_passed: Arc<std::sync::atomic::AtomicUsize>,
}

impl Served {
    fn start(server: Server) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let app = Arc::new(Mutex::new(rweb_example_orders::router(&server)));
        let answer = Arc::new(Mutex::new(ModuleAnswer::Serve));
        let listener = rt
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (shared, mode) = (app.clone(), answer.clone());
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (module_gate, props_gate) = (Gate::opened(), Gate::opened());
        let bytes_gate = Gate::opened();
        let call_gate = Gate::opened();
        let bytes = Arc::new(Mutex::new(StreamBytes::Serve));
        let rest = Arc::new(Mutex::new(StreamRest::Serve));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_changed = Arc::new(std::sync::Condvar::new());
        let modules_passed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let passed = modules_passed.clone();
        let (mg, pg, sn, sc) = (
            module_gate.clone(),
            props_gate.clone(),
            seen.clone(),
            seen_changed.clone(),
        );
        let (bg, bm, rq) = (bytes_gate.clone(), bytes.clone(), requests.clone());
        let cg = call_gate.clone();
        let rs = rest.clone();
        rt.spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let (shared, mode, asked) = (shared.clone(), mode.clone(), asked.clone());
                let (mg, pg, sn, sc) = (mg.clone(), pg.clone(), sn.clone(), sc.clone());
                let (bg, bm, rq) = (bg.clone(), bm.clone(), rq.clone());
                let passed = passed.clone();
                let cg = cg.clone();
                let rs = rs.clone();
                let service = hyper::service::service_fn(move |req: hyper::Request<Incoming>| {
                    let router = shared.lock().unwrap().clone();
                    rq.lock().unwrap().push((
                        req.uri().path().to_owned(),
                        req.headers()
                            .get(rweb_protocol::http::HEADER_GUESTS)
                            .map(|v| v.to_str().unwrap().to_owned()),
                    ));
                    let (bg, bm) = (bg.clone(), bm.clone());
                    let sc = sc.clone();
                    let module = req.uri().path().starts_with("/_rweb/guest/");
                    let actions = req.uri().path() == ACTIONS;
                    let mut answer = *mode.lock().unwrap();
                    if module && answer == ModuleAnswer::NotFoundFirst {
                        let n = asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        answer = if n == 0 {
                            ModuleAnswer::NotFound
                        } else {
                            ModuleAnswer::Serve
                        };
                    }
                    // Noted once its answer is decided: a test that waits for it knows which
                    // answer the request gets.
                    if module {
                        sn.lock().unwrap().push(Seen::Module);
                        sc.notify_all();
                    }
                    let call = req.uri().path().starts_with("/_rweb/rpc/");
                    if call {
                        sn.lock().unwrap().push(Seen::Call);
                        sc.notify_all();
                    }
                    let (mg, pg, sn) = (mg.clone(), pg.clone(), sn.clone());
                    let passed = passed.clone();
                    let cg = cg.clone();
                    let rest = *rs.lock().unwrap();
                    async move {
                        let req = req.map(axum::body::Body::new);
                        if call {
                            cg.pass().await;
                        }
                        if module {
                            mg.pass().await;
                            let _seen = sn.lock().unwrap();
                            passed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            sc.notify_all();
                        }
                        if actions {
                            let response = router.oneshot(req).await?;
                            let (parts, body) = response.into_parts();
                            let mode = *bm.lock().unwrap();
                            return Ok(hyper::Response::from_parts(
                                parts,
                                hold_rest(body, pg, (bg, mode), rest, sn),
                            ));
                        }
                        match (module, answer) {
                            (true, ModuleAnswer::NotFound) => Ok(hyper::Response::builder()
                                .status(404)
                                .body(axum::body::Body::empty())
                                .unwrap()),
                            (true, ModuleAnswer::Broken) => {
                                let (sends, body) = tokio::sync::mpsc::channel(1);
                                let broken = std::io::Error::other("broken");
                                let _ = sends.try_send(Err(axum::Error::new(broken)));
                                Ok(hyper::Response::new(axum::body::Body::from_stream(Rest(
                                    body,
                                ))))
                            }
                            (true, ModuleAnswer::Corrupt) => {
                                let response = router.oneshot(req).await?;
                                let (parts, body) = response.into_parts();
                                let mut bytes = axum::body::to_bytes(body, usize::MAX)
                                    .await
                                    .unwrap()
                                    .to_vec();
                                if let Some(last) = bytes.last_mut() {
                                    *last ^= 0xFF;
                                }
                                Ok(hyper::Response::from_parts(
                                    parts,
                                    axum::body::Body::from(bytes),
                                ))
                            }
                            _ => router.oneshot(req).await,
                        }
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
            app,
            answer,
            module_gate,
            props_gate,
            bytes_gate,
            call_gate,
            bytes,
            rest,
            requests,
            seen,
            seen_changed,
            modules_passed,
        }
    }

    /// The paths requested so far, in order.
    fn paths(&self) -> Vec<String> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .map(|(p, _)| p.clone())
            .collect()
    }

    /// The `X-Rweb-Guests` values of the requests for `path`, in order.
    fn listed(&self, path: &str) -> Vec<Option<String>> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| p == path)
            .map(|(_, v)| v.clone())
            .collect()
    }

    /// What the actions page's stream does after its first chunk, from now on.
    fn stream_rest(&self, rest: StreamRest) {
        *self.rest.lock().unwrap() = rest;
    }

    /// What the server does to the module's bytes in the actions page's stream from now on.
    fn stream_bytes(&self, mode: StreamBytes) {
        *self.bytes.lock().unwrap() = mode;
    }

    /// Waits until the server has seen `n` module requests (and decided their answers). The
    /// deadline is a deadlock guard only.
    /// Waits until `n` module requests passed `module_gate` (their answers are on the way).
    fn wait_modules_passed(&self, n: usize) {
        let seen = self.seen.lock().unwrap();
        let (_seen, waited) = self
            .seen_changed
            .wait_timeout_while(seen, Duration::from_secs(60), |_| {
                self.modules_passed
                    .load(std::sync::atomic::Ordering::SeqCst)
                    < n
            })
            .unwrap();
        assert!(!waited.timed_out(), "deadlock guard: no module answer went");
    }

    fn wait_modules(&self, n: usize) {
        let seen = self.seen.lock().unwrap();
        let (_seen, waited) = self
            .seen_changed
            .wait_timeout_while(seen, Duration::from_secs(60), |s| {
                s.iter().filter(|s| **s == Seen::Module).count() < n
            })
            .unwrap();
        assert!(
            !waited.timed_out(),
            "deadlock guard: no module request came"
        );
    }

    /// What the server saw so far.
    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    fn swap(&self, server: Server) {
        *self.app.lock().unwrap() = rweb_example_orders::router(&server);
    }

    fn answer(&self, answer: ModuleAnswer) {
        *self.answer.lock().unwrap() = answer;
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin)
    }
}

/// `body` with everything after its first chunk held at `gate` (noted in `seen` when it goes),
/// and the module's bytes, if they follow, held at the second gate and sent as its mode says;
/// after the first chunk the stream goes on, or not, as `rest` says.
fn hold_rest(
    body: axum::body::Body,
    gate: Arc<Gate>,
    (bytes_gate, mode): (Arc<Gate>, StreamBytes),
    rest: StreamRest,
    seen: Arc<Mutex<Vec<Seen>>>,
) -> axum::body::Body {
    let (tx, rx) = tokio::sync::mpsc::channel(16);
    tokio::spawn(async move {
        let mut data = body.into_data_stream();
        let mut first = true;
        loop {
            let next = std::future::poll_fn(|cx| {
                futures_core::Stream::poll_next(std::pin::Pin::new(&mut data), cx)
            })
            .await;
            let Some(chunk) = next else {
                return;
            };
            if !first && !matches!(rest, StreamRest::Serve | StreamRest::OtherMajor) {
                // Once the test let the rest go: the client has the first chunk by then.
                gate.pass().await;
                match rest {
                    StreamRest::Serve | StreamRest::OtherMajor => {}
                    StreamRest::Cut => return,
                    StreamRest::ServerError => {
                        let payload = rweb_protocol::payload::ServerError {
                            status: 500,
                            message: "the loader failed".into(),
                        }
                        .encode();
                        let mut frame = vec![0x7F];
                        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
                        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
                        frame.extend_from_slice(&payload);
                        let _ = tx.send(Ok(axum::body::Bytes::from(frame))).await;
                        return;
                    }
                    StreamRest::Reset => {
                        let reset = std::io::Error::other("the connection died");
                        let _ = tx.send(Err(axum::Error::new(reset))).await;
                        return;
                    }
                }
            }
            let chunk = match chunk {
                // The stream header's major (its fifth byte).
                Ok(c) if first && rest == StreamRest::OtherMajor => {
                    let mut c = c.to_vec();
                    c[4] = 1;
                    Ok(axum::body::Bytes::from(c))
                }
                // The module's bytes: their own chunk, the last.
                Ok(c) if !first && c.first() == Some(&0x45) => {
                    bytes_gate.pass().await;
                    let Some(c) = mangle(&c, mode) else {
                        return;
                    };
                    seen.lock().unwrap().push(Seen::Bytes);
                    Ok(axum::body::Bytes::from(c))
                }
                c => {
                    if !first {
                        gate.pass().await;
                        seen.lock().unwrap().push(Seen::Props);
                    }
                    c
                }
            };
            first = false;
            if tx.send(chunk).await.is_err() {
                return;
            }
        }
    });
    axum::body::Body::from_stream(Rest(rx))
}

/// `server` (its app as it is) offering `modules` at their addresses only: the bytes never come
/// in a page's stream (a bound of 0), so these tests see each module fetched.
fn offering<const N: usize>(server: &Server, modules: [Vec<u8>; N]) -> Server {
    offering_with(
        server,
        modules,
        ServerConfig::default().with_module_in_stream_limit(0),
    )
}

/// `server` (its app as it is) offering `modules` with `config`.
fn offering_with<const N: usize>(
    server: &Server,
    modules: [Vec<u8>; N],
    config: ServerConfig,
) -> Server {
    let bundle = server.bundle().clone();
    let config = support::offering(config, &bundle, modules);
    Server::new(bundle, config).unwrap()
}

/// The example's server offering its guest modules at their addresses only.
fn orders_server() -> Server {
    offering(&support::server(), example_modules())
}

/// The example's server offering its guest modules as a server does by default: the bytes of a
/// page's in the page's stream for a client that lacks them.
fn streaming_server() -> Server {
    support::server()
}

/// The build identity the example's pages carry: a module its server offers must carry it.
fn orders_build() -> Option<Vec<u8>> {
    rweb_example_orders::manifest()
        .pages()
        .iter()
        .find_map(|p| p.build)
        .map(|b| b.as_bytes().to_vec())
}

/// A module written by hand that describes itself as the example's interactive pages: `start`
/// and `input` are the bodies of `rweb_start` and `rweb_input` (each leaves an i32). Memory
/// holds a snapshot showing "ok" (node 2) at 0, at 200 two `log` records: "hello", then a panic's "boom", and
/// at 300 four bytes that are no record at all.
fn hand_module(start: &str, input: &str) -> Vec<u8> {
    hand_module_showing(&[], start, input)
}

/// [`hand_module`], with `snapshot` at 400: `$page` hands it over.
fn hand_module_showing(snapshot: &[u8], start: &str, input: &str) -> Vec<u8> {
    let page: String = snapshot.iter().map(|b| format!("\\{b:02x}")).collect();
    let size = snapshot.len();
    let wat = format!(
        r#"(module
  (import "rweb" "output" (func $output (param i32 i32)))
  (memory (export "memory") 1)
  (data (i32.const 0) "\02\17\02\03\01\01\00\0e\01\01\02\03\02\02\00\08\03\02ok\0a\03\01\00\02")
  (data (i32.const 200) "\01\06\00hello\01\05\02boom")
  (data (i32.const 300) "\ff\ff\ff\ff")
  (data (i32.const 400) "{page}")
  (func $snapshot (call $output (i32.const 0) (i32.const 25)))
  (func $logs (call $output (i32.const 200) (i32.const 15)))
  (func $garbage (call $output (i32.const 300) (i32.const 4)))
  (func $page (call $output (i32.const 400) (i32.const {size})))
  (func (export "rweb_alloc") (param i32) (result i32) (i32.const 1024))
  (func (export "rweb_start") (param $ptr i32) (param $len i32) (result i32) {start})
  (func (export "rweb_input") (param $ptr i32) (param $len i32) (result i32) {input}))"#
    );
    let mut bytes = wat::parse_str(wat).unwrap();
    let payload = Description {
        contract: rweb_view::guest::CONTRACT,
        level: Some(rweb_view::vocab::LEVEL),
        routes: vec![
            "/orders/{id}/actions".into(),
            "/orders/{id}/delivery".into(),
            "/orders/{id}/about".into(),
            "/orders/{id}/items".into(),
            "/orders/{id}/shipping".into(),
            "/archive".into(),
        ],
        build: orders_build(),
    }
    .encode();
    push_section(&mut bytes, rweb_view::guest::section::NAME, &payload);
    bytes
}

/// Ends `module` with the custom section `name` holding `payload`.
fn push_section(module: &mut Vec<u8>, name: &str, payload: &[u8]) {
    let mut section = Vec::new();
    leb(&mut section, name.len());
    section.extend_from_slice(name.as_bytes());
    section.extend_from_slice(payload);
    module.push(0);
    leb(module, section.len());
    module.extend_from_slice(&section);
}

fn leb(out: &mut Vec<u8>, mut n: usize) {
    loop {
        let byte = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

// ---- the tab --------------------------------------------------------------------------------

/// A tab whose runtime runs guests, on an engine of its own.
fn tab() -> BrowserTab {
    tab_and_engine().0
}

fn runtime() -> rweb_runtime::Runtime {
    let fetcher = ThreadedFetcher::native(NativeConfig::default(), CookieJar::default()).unwrap();
    // No page fetched ahead here expires by time.
    let ahead = AheadLimits::DEFAULT.with_lifetime(Duration::from_secs(86_400));
    rweb_browser::runtime(
        Rc::new(fetcher),
        Rc::new(BrowserEmbedder::new()),
        RuntimeLimits::DEFAULT.with_ahead(ahead),
        None,
    )
}

/// A tab of a new process (a fresh runtime and engine) running guests, keeping its caches
/// and module bytes under `dir`.
fn process_tab(dir: &Path) -> (BrowserTab, Rc<WasmtimeEngine>) {
    let fetcher = ThreadedFetcher::native(NativeConfig::default(), CookieJar::default()).unwrap();
    let engine = Rc::new(WasmtimeEngine::with_time_held().unwrap());
    let runtime = rweb_browser::runtime(
        Rc::new(fetcher),
        Rc::new(BrowserEmbedder::new()),
        RuntimeLimits::DEFAULT,
        Some(dir.to_path_buf()),
    )
    .with_guest_engine(engine.clone());
    (BrowserTab::new(Rc::new(runtime)), engine)
}

/// A tab running guests on a fresh engine, and the engine (to see what it compiled).
fn tab_and_engine() -> (BrowserTab, Rc<WasmtimeEngine>) {
    let engine = Rc::new(WasmtimeEngine::with_time_held().unwrap());
    let runtime = runtime().with_guest_engine(engine.clone());
    (BrowserTab::new(Rc::new(runtime)), engine)
}

/// Runs `nav` (and what it continues as) to its end, then the page's tasks, as the window does.
fn drive(tab: &mut BrowserTab, nav: Option<Nav>) {
    let mut next = nav;
    while let Some(nav) = next.take() {
        let result = block_on(nav.future);
        next = tab.finished(nav.generation, result).next();
    }
    run_tasks(tab);
}

/// Runs the page's tasks until it has none, as the window does after each frame.
fn run_tasks(tab: &mut BrowserTab) {
    while tab.has_tasks() {
        let tasks = tab.tasks();
        if let Some(nav) = finish(tab, tasks) {
            drive(tab, Some(nav));
        }
    }
}

/// Drives `tasks` and hands their end to the tab: the navigation it starts, if any.
fn finish(tab: &mut BrowserTab, tasks: Tasks) -> Option<Nav> {
    let Tasks { tab: id, future } = tasks;
    let result = block_on(future);
    tab.tasks_done(id, result)
}

/// Clicks `key` and runs what follows (tasks, a navigation they start).
fn click(tab: &mut BrowserTab, key: &str) {
    let tasks = tab.click(key).unwrap_or_else(|d| panic!("{d}"));
    let nav = finish(tab, tasks);
    drive(tab, nav);
}

/// The element page shown, with its banner.
fn element(tab: &mut BrowserTab) -> (PageFrame, Option<String>) {
    match tab.render() {
        PageView::Page {
            output: PageOutput::Element(root),
            banner,
            ..
        } => (root, banner.map(|b| b.to_string())),
        other => panic!("not an element page: {other:?}"),
    }
}

fn open(tab: &mut BrowserTab, served: &Served, path: &str) {
    let nav = tab.submit(&served.url(path));
    drive(tab, nav);
}

fn producer_line(tab: &BrowserTab) -> String {
    Snapshot::of(tab).producer_line().unwrap_or_default()
}

// ---- the actions page as its guest ------------------------------------------------------------

#[test]
fn the_actions_page_runs_as_its_guest_from_the_server_s_first_frame() {
    let served = Served::start(orders_server());
    let mut guest = tab();
    open(&mut guest, &served, ACTIONS);

    assert_eq!(guest.guest_phase(), Some(GuestPhase::Running));
    assert_eq!(guest.state_word(), "ready");
    assert!(matches!(guest.load_state(), LoadState::Ready { .. }));
    assert!(matches!(
        guest.producer(),
        Some(Producer::Guest {
            phase: GuestPhase::Running,
            ..
        })
    ));
    assert!(
        producer_line(&guest).starts_with("page: guest module "),
        "{}",
        producer_line(&guest)
    );
    // Its guest took over from the server's first frame, which was the same.
    assert_eq!(
        guest.frame_phase(),
        Some(FramePhase::TakenOver(Takeover::Matched {
            by: TakenBy::Guest,
            delivered: 0
        }))
    );

    // A click calls a server function, twice; the guest shows its answer.
    let (first, banner) = element(&mut guest);
    assert_eq!(banner, None);
    assert!(first.find("refresh").is_some(), "{}", first.text());
    for _ in 0..2 {
        click(&mut guest, "refresh");
        let (frame, banner) = element(&mut guest);
        assert_eq!(banner, None);
        assert!(
            frame.find("status").unwrap().text().contains("Ada"),
            "{}",
            frame.text()
        );
    }
    assert_eq!(calls(&served), 2);

    // The module came from its immutable address, in the page's transfer log.
    let lines = Snapshot::of(&guest).transfer_lines();
    assert!(
        lines.iter().any(|l| l.contains("/_rweb/guest/")),
        "{lines:#?}"
    );

    // Other pages are not guests: a document page comes as its document.
    open(&mut guest, &served, "/orders/1");
    assert_eq!(guest.guest_phase(), None);
    assert_eq!(guest.producer(), Some(Producer::Data));
}

/// The Zig example's server (`examples/zig-guest`), offering its committed module.
fn zig_server() -> Server {
    let bundle = rweb_example_zig_guest::bundle().unwrap();
    let module = std::fs::read(rweb_example_zig_guest::MODULE).unwrap_or_else(|e| {
        panic!(
            "{}: {e}; it is built with `{}`",
            rweb_example_zig_guest::MODULE,
            rweb_example_zig_guest::BUILD_COMMAND
        )
    });
    let module = GuestModule::from_bytes(module, &bundle).unwrap();
    Server::new(bundle, ServerConfig::default().with_guest(module)).unwrap()
}

/// The Zig page asks for its stored count in its start call. The store answers at once, so
/// the guest is called again before the load lets go of it: that call must end too.
#[test]
fn a_guest_whose_start_makes_a_request_answered_at_once_runs() {
    let served = Served::start(zig_server());
    let mut guest = tab();
    for count in 0..2 {
        open(&mut guest, &served, rweb_example_zig_guest::ROUTE);
        assert_eq!(guest.guest_phase(), Some(GuestPhase::Running));
        let (page, banner) = element(&mut guest);
        assert_eq!(banner, None);
        assert_eq!(
            page.find("count").unwrap().text(),
            format!("Count: {count}")
        );
        assert_eq!(
            page.find("store").unwrap().text(),
            "Kept in this origin's store."
        );
        click(&mut guest, "increment");
        let (page, banner) = element(&mut guest);
        assert_eq!(banner, None);
        assert_eq!(
            page.find("count").unwrap().text(),
            format!("Count: {}", count + 1)
        );
    }
}

#[test]
fn a_call_in_flight_when_the_tab_navigates_lands_nowhere() {
    let served = Served::start(orders_server());
    let mut t = tab();
    open(&mut t, &served, ACTIONS);
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
    // A click calls a server function, whose answer is held.
    served.call_gate.close();
    let Tasks { tab: id, future } = t.click("refresh").unwrap_or_else(|d| panic!("{d}"));
    let mut future: LocalFuture<_> = future;
    let sent = poll_until(&mut future, || calls(&served) == 1);
    assert!(sent.is_none(), "the call ended before the server saw it");
    // The user goes to another page while the answer is on its way.
    open(&mut t, &served, "/orders/1");
    assert_eq!(t.guest_phase(), None);
    served.call_gate.open();
    let result = block_on(future);
    assert_eq!(t.tasks_done(id, result).map(|n| n.generation), None);
    run_tasks(&mut t);
    // Only the new page shows; the answer reached no guest.
    assert!(
        matches!(
            t.render(),
            PageView::Page {
                output: PageOutput::Document(_),
                banner: None,
                ..
            }
        ),
        "{:?}",
        t.render()
    );
    assert_eq!(t.producer(), Some(Producer::Data));
    assert_eq!(calls(&served), 1);
}

// ---- a guest that cannot run --------------------------------------------------------------------

/// Opens the actions page in a guest tab; its guest must fail at `step`. The server's first
/// frame stays, marked not interactive, the notice line says why, a click on it does nothing
/// and waits for nothing, and no server function is called. Then the server is fixed and the
/// page loaded again: it starts over, and runs.
fn fails(served: &Served, step: GuestStep) -> BrowserTab {
    let mut t = tab();
    open(&mut t, served, ACTIONS);
    match t.guest_phase() {
        Some(GuestPhase::Failed { step: s, .. }) => assert_eq!(s, step),
        other => panic!("not a failure at {step:?}: {other:?}"),
    }
    assert!(t.guest_page().is_none());
    let state = t.load_state();
    assert!(
        matches!(
            state,
            LoadState::Failed {
                last_good: true,
                ..
            }
        ),
        "{state:?}"
    );
    assert_eq!(t.frame_phase(), Some(FramePhase::Inert));
    let (frame, banner) = element(&mut t);
    assert!(
        banner
            .as_deref()
            .is_some_and(|b| b.contains("not interactive")),
        "{banner:?}"
    );
    assert!(
        frame.find("status").unwrap().text().contains("Order #1"),
        "the server's first frame: {}",
        frame.text()
    );
    let notice = t.notice().unwrap_or_default().to_owned();
    assert!(notice.contains("does not respond to input"), "{notice}");
    assert!(
        producer_line(&t).contains("could not be"),
        "{}",
        producer_line(&t)
    );
    // A click does nothing, and is not queued.
    let calls_before = calls(served);
    assert!(t.click("refresh").is_err());
    assert!(!t.has_tasks());
    assert_eq!(t.frame_phase(), Some(FramePhase::Inert));
    assert_eq!(calls(served), calls_before);
    t
}

/// Loads the page again with the example's own server: it starts over, and runs.
fn reload_runs(served: &Served, t: &mut BrowserTab) {
    served.swap(orders_server());
    served.answer(ModuleAnswer::Serve);
    let nav = t.reload();
    drive(t, nav);
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
    assert!(matches!(t.load_state(), LoadState::Ready { .. }));
    interactive(t);
}

#[test]
fn a_module_that_cannot_be_fetched_leaves_the_first_frame_not_interactive() {
    let served = Served::start(orders_server());
    served.answer(ModuleAnswer::NotFound);
    let mut t = fails(&served, GuestStep::Fetch);
    assert!(t.notice().unwrap().contains("404"), "{:?}", t.notice());
    assert_eq!(
        module_requests(&served),
        1,
        "asked once, not again by itself"
    );
    reload_runs(&served, &mut t);
}

/// The page is here, and came as its address says: only its program did not. So the header says nothing of a
/// page that was not loaded, or not again.
#[test]
fn a_page_whose_module_did_not_come_is_not_one_that_did_not() {
    let served = Served::start(orders_server());
    served.answer(ModuleAnswer::Broken);
    let mut t = tab();
    open(&mut t, &served, ACTIONS);
    let phase = t.guest_phase();
    let is_request = |step| matches!(step, GuestStep::Request(_));
    assert!(
        matches!(phase, Some(GuestPhase::Failed { step, .. }) if is_request(step)),
        "{phase:?}"
    );
    assert_eq!(t.frame_phase(), Some(FramePhase::Inert));
    let came = Label::Connection {
        security: Security::LoopbackHttp,
        came: true,
    };
    assert_eq!(t.label(), Some(came));
    reload_runs(&served, &mut t);
    assert_eq!(t.label(), Some(came));
}

#[test]
fn a_module_whose_bytes_do_not_verify_leaves_the_first_frame_not_interactive() {
    let served = Served::start(orders_server());
    served.answer(ModuleAnswer::Corrupt);
    let mut t = fails(&served, GuestStep::Verify);
    reload_runs(&served, &mut t);
}

#[test]
fn a_module_that_does_not_compile_leaves_the_first_frame_not_interactive() {
    // A type section after the code section: the module's sections are out of order.
    let mut module = hand_module("(call $snapshot) (i32.const 0)", "(i32.const 0)");
    module.extend_from_slice(&[0x01, 0x01, 0x00]);
    let served = Served::start(offering(&support::server(), [module]));
    let mut t = fails(&served, GuestStep::Compile);
    reload_runs(&served, &mut t);
}

#[test]
fn a_module_whose_start_traps_leaves_the_first_frame_not_interactive() {
    let module = hand_module("(unreachable)", "(i32.const 0)");
    let served = Served::start(offering(&support::server(), [module]));
    let mut t = fails(&served, GuestStep::Start);
    reload_runs(&served, &mut t);
}

#[test]
fn a_module_whose_start_gives_up_leaves_the_first_frame_not_interactive() {
    let module = hand_module("(i32.const 5)", "(i32.const 0)");
    let served = Served::start(offering(&support::server(), [module]));
    let mut t = fails(&served, GuestStep::Start);
    assert!(t.notice().unwrap().contains("code 5"), "{:?}", t.notice());
    reload_runs(&served, &mut t);
}

#[test]
fn a_guest_that_stops_before_its_first_frame_leaves_the_server_s_not_interactive() {
    // Its start hands the host four bytes that are no record: it stops before it drew.
    let module = hand_module("(call $garbage) (i32.const 0)", "(i32.const 0)");
    let served = Served::start(offering(&support::server(), [module]));
    let mut t = fails(&served, GuestStep::Start);
    assert!(
        t.notice().unwrap().contains("malformed"),
        "{:?}",
        t.notice()
    );
    reload_runs(&served, &mut t);
}

// ---- a guest that stops after it ran, and its log lines --------------------------------------

#[test]
fn a_guest_that_stops_keeps_its_last_frame_and_says_why_and_its_logs_reach_the_console() {
    // It draws "ok", then logs "hello" and a panic's "boom" on a click, and traps.
    let module = hand_module(
        "(call $snapshot) (i32.const 0)",
        "(call $logs) (unreachable)",
    );
    let served = Served::start(offering(&support::server(), [module]));
    let mut t = tab();
    open(&mut t, &served, ACTIONS);
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
    let (frame, banner) = element(&mut t);
    assert_eq!(banner, None);
    assert!(frame.text().contains("ok"), "{}", frame.text());

    let node = NodeId::new(2).unwrap();
    let tasks = t.click_node(node).unwrap();
    assert_eq!(finish(&mut t, tasks).map(|n| n.generation), None);
    let Some(GuestPhase::Stopped(reason)) = t.guest_phase() else {
        panic!("not stopped: {:?}", t.guest_phase())
    };
    // Its last frame stays, with why; nothing starts it again.
    let (frame, banner) = element(&mut t);
    assert!(frame.text().contains("ok"), "{}", frame.text());
    assert!(banner.unwrap().contains(&reason));
    assert!(matches!(
        t.load_state(),
        LoadState::Failed {
            last_good: true,
            ..
        }
    ));
    assert!(t.click_node(node).is_err());
    assert!(!t.has_tasks());
    assert!(matches!(t.guest_phase(), Some(GuestPhase::Stopped(_))));
    assert!(t.notice().is_none(), "it ran: {:?}", t.notice());

    // The log lines it wrote before the trap, the panic's among them.
    let console = Snapshot::of(&t).console_lines();
    assert_eq!(
        console,
        ["out  hello", "err  panicked: boom"],
        "{console:#?}"
    );
}

// ---- what the browser carries out by itself -------------------------------------------------

#[test]
fn a_disclosure_needs_nothing_of_the_page_s_code_and_works_after_it_stopped() {
    // A disclosure (2) of a box (4), and a button (5). The guest logs each time it is told
    // anything, then traps.
    let batch = rweb_view::encode(
        &rweb_view::parse_ops(
            "create 1 box\nroot 1\n\
             create 2 disclosure fallback=box\nset 2 key=\"more\" toggles=\"details\"\ninsert 1 0 2\n\
             create 4 box\nset 4 key=\"details\"\ninsert 1 1 4\n\
             create 5 button fallback=box\nset 5 key=\"go\" clickable=true\ninsert 1 2 5",
        )
        .unwrap(),
    );
    // A snapshot's record: its tag, its length and the batch.
    let mut record = vec![0x02];
    leb(&mut record, batch.len());
    record.extend_from_slice(&batch);
    let module = hand_module_showing(
        &record,
        "(call $page) (i32.const 0)",
        "(call $logs) (unreachable)",
    );
    let served = Served::start(offering(&support::server(), [module]));
    let mut t = tab();
    open(&mut t, &served, ACTIONS);
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
    let hidden = |t: &mut BrowserTab| {
        let (frame, _) = element(t);
        frame.hides(frame.find("details").unwrap().node())
    };
    // Closed until the user opens it. The page is not told.
    assert!(hidden(&mut t));
    drop(t.click("more").unwrap());
    assert!(!hidden(&mut t));
    assert!(!t.has_tasks());
    assert!(Snapshot::of(&t).console_lines().is_empty());

    click(&mut t, "go");
    assert!(matches!(t.guest_phase(), Some(GuestPhase::Stopped(_))));
    assert!(!hidden(&mut t));
    drop(t.click("more").unwrap());
    assert!(hidden(&mut t));
    assert!(t.click("go").is_err());
}

#[test]
fn a_text_input_s_quiet_time_is_counted_by_the_runtime_s_clock() {
    // A text input (2) that reports each edit once the user paused. The guest logs each time it
    // is told anything.
    let batch = rweb_view::encode(
        &rweb_view::parse_ops(
            "create 1 box\nroot 1\n\
             create 2 text_input fallback=text\n\
             set 2 key=\"find\" report=edit quiet_time=300\ninsert 1 0 2",
        )
        .unwrap(),
    );
    let mut record = vec![0x02];
    leb(&mut record, batch.len());
    record.extend_from_slice(&batch);
    let module = hand_module_showing(
        &record,
        "(call $page) (i32.const 0)",
        "(call $logs) (i32.const 0)",
    );
    let served = Served::start(offering(&support::server(), [module]));
    let now = Rc::new(Cell::new(Duration::ZERO));
    let clock = now.clone();
    let runtime = runtime()
        .with_guest_engine(Rc::new(WasmtimeEngine::with_time_held().unwrap()))
        .with_clock(Rc::new(move || clock.get()));
    let mut t = BrowserTab::new(Rc::new(runtime));
    open(&mut t, &served, ACTIONS);
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
    let node = element(&mut t).0.find("find").unwrap().node();
    let told = |t: &BrowserTab| !Snapshot::of(t).console_lines().is_empty();
    drop(t.act(Action::Focus(node)).unwrap());
    for (at, text) in [(0, "a"), (200, "ab")] {
        now.set(Duration::from_millis(at));
        let text = text.to_owned();
        drop(t.act(Action::Edit { node, text }).unwrap());
        assert!(!t.has_tasks(), "{at}");
        assert_eq!(t.next_due(), Some(Duration::from_millis(300)), "{at}");
    }
    now.set(Duration::from_millis(499));
    assert!(t.due().is_none());
    assert_eq!(t.next_due(), Some(Duration::from_millis(1)));
    now.set(Duration::from_millis(500));
    let tasks = t.due().expect("the report is due");
    assert_eq!(t.next_due(), None);
    assert!(finish(&mut t, tasks).is_none());
    assert!(told(&t));
    assert!(t.due().is_none());
}

#[test]
fn a_dialog_needs_nothing_of_the_page_s_code_and_works_after_it_stopped() {
    // A disclosure (2) of a dialog (3) with a button (4) in it, and a button (5) that it is over.
    let batch = rweb_view::encode(
        &rweb_view::parse_ops(
            "create 1 box\nroot 1\n\
             create 2 disclosure fallback=box\nset 2 key=\"ask\" toggles=\"sure\"\ninsert 1 0 2\n\
             create 3 dialog fallback=box\nset 3 key=\"sure\"\ninsert 1 1 3\n\
             create 4 button fallback=box\nset 4 key=\"no\" closes=true\ninsert 3 0 4\n\
             create 5 button fallback=box\nset 5 key=\"go\" clickable=true\ninsert 1 2 5",
        )
        .unwrap(),
    );
    let mut record = vec![0x02];
    leb(&mut record, batch.len());
    record.extend_from_slice(&batch);
    let module = hand_module_showing(
        &record,
        "(call $page) (i32.const 0)",
        "(call $logs) (unreachable)",
    );
    let served = Served::start(offering(&support::server(), [module]));
    let mut t = tab();
    open(&mut t, &served, ACTIONS);
    let open_now = |t: &mut BrowserTab| {
        let (frame, _) = element(t);
        let controls = frame.controls();
        (controls.open_overlays().count(), controls.focus().node())
    };
    let node = |t: &mut BrowserTab, key: &str| Some(element(t).0.find(key).unwrap().node());
    let opens_and_closes = |t: &mut BrowserTab| {
        drop(t.click("ask").unwrap());
        assert_eq!(open_now(t), (1, node(t, "no")));
        drop(t.click("no").unwrap());
        assert_eq!(open_now(t), (0, node(t, "ask")));
        drop(t.click("ask").unwrap());
        let dialog = node(t, "sure").unwrap();
        drop(t.act(Action::Dismiss(dialog)).unwrap());
        assert_eq!(open_now(t), (0, node(t, "ask")));
    };
    opens_and_closes(&mut t);
    // What is behind it is not clicked, and the page has heard of nothing.
    drop(t.click("ask").unwrap());
    assert!(t.click("go").is_err());
    drop(t.click("no").unwrap());
    assert!(!t.has_tasks());
    assert!(Snapshot::of(&t).console_lines().is_empty());

    click(&mut t, "go");
    assert!(matches!(t.guest_phase(), Some(GuestPhase::Stopped(_))));
    opens_and_closes(&mut t);
}

#[test]
fn a_page_s_timers_wait_while_its_tab_is_hidden() {
    use rweb_view::guest::{Command, Request, encode_request};
    // It asks for a timer that repeats as it starts, and logs each time it is called.
    let batch = rweb_view::encode(&rweb_view::parse_ops("create 1 box\nroot 1").unwrap());
    let mut record = vec![0x02];
    leb(&mut record, batch.len());
    record.extend_from_slice(&batch);
    let ask = Request {
        number: 1.try_into().unwrap(),
        command: Command::StartTimer {
            after_ms: 1000,
            repeats: true,
        },
    };
    encode_request(&mut record, &ask);
    let module = hand_module_showing(
        &record,
        "(call $page) (i32.const 0)",
        "(call $logs) (i32.const 0)",
    );
    let served = Served::start(offering(&support::server(), [module]));
    let now = Rc::new(Cell::new(Duration::ZERO));
    let clock = now.clone();
    let runtime = runtime()
        .with_guest_engine(Rc::new(WasmtimeEngine::with_time_held().unwrap()))
        .with_clock(Rc::new(move || clock.get()));
    let mut t = BrowserTab::new(Rc::new(runtime));
    open(&mut t, &served, ACTIONS);
    let second = Duration::from_secs(1);
    let calls = |t: &BrowserTab| Snapshot::of(t).console_lines().len() / 2;
    let comes = |t: &mut BrowserTab| {
        let tasks = t.due().expect("it is due");
        assert!(finish(t, tasks).is_none());
    };
    assert_eq!(t.next_due(), Some(second));
    now.set(second);
    comes(&mut t);
    assert_eq!((calls(&t), t.next_due()), (1, Some(second)));
    t.set_hidden(true);
    now.set(second * 10);
    assert_eq!(t.next_due(), None);
    assert!(t.due().is_none());
    t.set_hidden(false);
    assert_eq!(t.next_due(), Some(Duration::ZERO));
    comes(&mut t);
    assert_eq!((calls(&t), t.next_due()), (2, Some(second)));
}

#[test]
fn a_key_names_a_node_of_the_page_shown_and_of_nothing_else() {
    // A button (2) and a card that leads elsewhere (3).
    let batch = rweb_view::encode(
        &rweb_view::parse_ops(
            "create 1 box\nroot 1\n\
             create 2 button fallback=box\nset 2 key=\"go\" clickable=true shortcut=\"g\"\ninsert 1 0 2\n\
             create 3 link_box fallback=box\nset 3 href=\"/orders\" shortcut=\"secondary-enter\"\ninsert 1 1 3",
        )
        .unwrap(),
    );
    let mut record = vec![0x02];
    leb(&mut record, batch.len());
    record.extend_from_slice(&batch);
    let module = hand_module_showing(&record, "(call $page) (i32.const 0)", "(unreachable)");
    let served = Served::start(offering(&support::server(), [module]));
    let mut t = tab();
    let g = Keystroke {
        key: "g",
        ..Keystroke::default()
    };
    let enter = Keystroke {
        key: "enter",
        secondary: true,
        ..Keystroke::default()
    };
    assert_eq!(t.shortcut(&g), None);
    open(&mut t, &served, ACTIONS);
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
    let go = t.shortcut(&g).unwrap();
    assert_eq!(t.page_node("go"), Some(go));
    assert_eq!(t.link_at(go), None);
    let card = t.shortcut(&enter).unwrap();
    assert_eq!(t.link_at(card).as_deref(), Some("/orders"));
    // What it leads to is a document, whose browser has no key of the page's.
    let nav = t.follow_link("/orders").unwrap();
    drive(&mut t, Some(nav));
    assert!(matches!(
        t.render(),
        PageView::Page {
            output: PageOutput::Document(_),
            ..
        }
    ));
    assert_eq!(t.shortcut(&g), None);
    assert_eq!(t.shortcut(&enter), None);
}

// ---- closed or navigated while the module is fetched or compiled ----------------------------

/// A tab left in the middle of starting a guest, the step it is at held there.
struct Middle {
    tab: BrowserTab,
    nav: Option<Nav>,
    engine: Rc<WasmtimeEngine>,
    /// Every compile turn of the engine, taken so that a compile waits (at `compiling`).
    turns: Vec<rweb_guest::Turn>,
}

impl Middle {
    /// Lets the step it is at go on: the module's answers and the compile.
    fn release(&mut self, served: &Served) {
        served.module_gate.open();
        self.turns.clear();
    }
}

/// Starts the actions page in a fresh guest tab and polls its navigation until its guest is
/// at `phase` (the page may still be arriving: the module is prepared alongside). The step
/// is held there, whatever the threads' timing, until [`Middle::release`]: at `fetching` the
/// module's answer waits at the server's gate, at `compiling` the compile waits for a turn.
fn started_until(served: &Served, phase: &str) -> Middle {
    let (mut t, engine) = tab_and_engine();
    let mut turns = Vec::new();
    match phase {
        "fetching" => served.module_gate.close(),
        "compiling" => {
            for _ in 0..rweb_guest::MAX_CONCURRENT_COMPILES {
                turns.push(block_on(engine.compile_gate().turn()));
            }
        }
        _ => unreachable!("{phase}"),
    }
    let mut nav = t.submit(&served.url(ACTIONS)).unwrap();
    let reached = poll_until(&mut nav.future, || {
        t.guest_progress().is_some_and(|p| p.name() == phase)
    });
    assert!(reached.is_none(), "the navigation ended before `{phase}`");
    Middle {
        tab: t,
        nav: Some(nav),
        engine,
        turns,
    }
}

/// What the guest left in the middle came to, once its navigation's work ended: nothing was
/// compiled after a fetch was left, and nothing the fetch or the compile brought back was
/// taken (no guest page started).
fn left_alone(m: &Middle, phase: &str) {
    if phase == "fetching" {
        assert_eq!(m.engine.cached_modules(), 0, "nothing was compiled");
    }
    assert!(m.tab.guest_page().is_none());
    assert!(
        !matches!(
            m.tab.guest_progress(),
            Some(GuestPhase::Starting | GuestPhase::Running)
        ),
        "{:?}",
        m.tab.guest_progress()
    );
}

/// The rest of `nav`'s work runs to its end: it changes nothing.
fn finish_overtaken(t: &mut BrowserTab, mut nav: Nav) {
    let result = poll_until(&mut nav.future, || false).unwrap();
    assert!(!t.finished(nav.generation, result).taken());
}

#[test]
fn a_tab_closed_while_its_module_is_fetched_or_compiled_drops_what_that_brings() {
    let served = Served::start(orders_server());
    for phase in ["fetching", "compiling"] {
        let mut m = started_until(&served, phase);
        m.tab.close();
        m.release(&served);
        let nav = m.nav.take().unwrap();
        finish_overtaken(&mut m.tab, nav);
        left_alone(&m, phase);
        assert_eq!(m.tab.guest_phase(), None);
        assert!(m.tab.guest_page().is_none());
        assert!(matches!(m.tab.load_state(), LoadState::Blank));
    }
}

#[test]
fn a_tab_navigated_while_its_module_is_fetched_or_compiled_shows_the_new_page_only() {
    let served = Served::start(orders_server());
    for phase in ["fetching", "compiling"] {
        let mut m = started_until(&served, phase);
        let new = m.tab.submit(&served.url("/orders/1"));
        m.release(&served);
        let old = m.nav.take().unwrap();
        finish_overtaken(&mut m.tab, old);
        left_alone(&m, phase);
        let t = &mut m.tab;
        drive(t, new);
        assert_eq!(t.guest_phase(), None, "{phase}");
        assert_eq!(t.producer(), Some(Producer::Data), "{phase}");
        assert!(matches!(
            t.render(),
            PageView::Page {
                output: PageOutput::Document(_),
                ..
            }
        ));
    }
}

// ---- a load that fails after the module was announced ----------------------------------------

/// The runtime tab's error, once its load failed.
fn tab_error(t: &BrowserTab) -> Option<String> {
    let rt = t.runtime_tab()?;
    let instance = rt.borrow();
    match instance.state() {
        TabState::Failed { error, .. } => Some(error.to_string()),
        _ => None,
    }
}

/// Opens the actions page in a fresh guest tab whose stream goes on after its first chunk as
/// `rest` says (once the tab saw the module announced), its module's answer held at the
/// server's gate when `gated`, and polls the navigation until the runtime tab's load failed. Then the guest is not on its way, and the
/// notice and devtools' page line say what the tab's error says; the module's answer is let
/// go, and nothing it brings changes anything (nothing is compiled when it was held); and a
/// new navigation runs the page's guest.
fn load_fails_after_the_announcement(served: &Served, rest: StreamRest, gated: bool) -> String {
    served.stream_rest(rest);
    if gated {
        served.module_gate.close();
    }
    served.props_gate.close();
    let (mut t, engine) = tab_and_engine();
    let mut nav = t.submit(&served.url(ACTIONS)).unwrap();
    let announced = poll_until(&mut nav.future, || t.guest_progress().is_some());
    assert!(announced.is_none(), "{rest:?}: the navigation ended first");
    served.props_gate.open();
    let mut ended = poll_until(&mut nav.future, || tab_error(&t).is_some());
    let error = tab_error(&t).expect("the load failed");
    if ended.is_none() {
        // The load failed while its navigation was polled: the navigation sees it at its next
        // poll, and ends.
        let mut cx = Context::from_waker(Waker::noop());
        if let Poll::Ready(result) = nav.future.as_mut().poll(&mut cx) {
            ended = Some(result);
        }
    }
    let check = |t: &BrowserTab| {
        assert!(
            matches!(
                t.guest_progress(),
                Some(GuestPhase::Failed { step: GuestStep::Load, ref reason }) if *reason == error
            ),
            "{rest:?}: {:?}",
            t.guest_progress()
        );
        assert!(
            !t.guest_progress().is_some_and(|p| p.pending()),
            "{rest:?}: the guest is still on its way: {:?}",
            t.guest_progress()
        );
        // The page area says it, and nothing beside it does: the header has two words for it.
        assert_eq!(t.notice(), None, "{rest:?}: {error}");
        assert_eq!(t.label(), Some(Label::Failed("Not loaded")), "{rest:?}");
        assert!(
            producer_line(t).contains(&error),
            "{rest:?}: devtools: {:?}, the tab's error: {error}",
            producer_line(t)
        );
        assert!(
            matches!(t.load_state(), LoadState::Failed { .. }),
            "{:?}",
            t.load_state()
        );
        assert_eq!(t.frame_phase(), None, "{rest:?}: no frame came");
    };
    match ended {
        Some(result) => {
            assert!(t.finished(nav.generation, result).taken());
        }
        None => panic!(
            "{rest:?}: the navigation went on after its load failed, its guest {:?}",
            t.guest_progress()
        ),
    }
    check(&t);
    let before = format!("{:?}", t.guest_progress());
    // The module's answer goes: what it brings lands nowhere.
    served.module_gate.open();
    run_tasks(&mut t);
    assert_eq!(format!("{:?}", t.guest_progress()), before, "{rest:?}");
    check(&t);
    if gated {
        assert_eq!(engine.cached_modules(), 0, "{rest:?}: nothing was compiled");
    }
    // A new navigation runs its guest.
    served.stream_rest(StreamRest::Serve);
    let nav = t.reload();
    drive(&mut t, nav);
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running), "{rest:?}");
    interactive(&mut t);
    error
}

#[test]
fn a_stream_cut_short_or_dropped_after_the_announcement_ends_its_guest() {
    // The module's bytes were to follow in the stream, which never brings them.
    let served = Served::start(streaming_server());
    for rest in [StreamRest::Cut, StreamRest::Reset] {
        load_fails_after_the_announcement(&served, rest, true);
    }
}

#[test]
fn a_server_error_after_the_announcement_ends_its_guest() {
    let served = Served::start(orders_server());
    let error = load_fails_after_the_announcement(&served, StreamRest::ServerError, false);
    assert!(error.contains("500"), "{error}");
}

#[test]
fn a_load_that_fails_while_the_module_is_fetched_from_its_address_drops_what_that_brings() {
    let served = Served::start(orders_server());
    load_fails_after_the_announcement(&served, StreamRest::Cut, true);
}

#[test]
fn a_stream_of_another_major_leaves_no_guest_on_its_way() {
    // Refused at its header: no module was announced, so no guest was ever on its way.
    let served = Served::start(orders_server());
    served.stream_rest(StreamRest::OtherMajor);
    served.module_gate.close();
    let (mut t, engine) = tab_and_engine();
    let mut nav = t.submit(&served.url(ACTIONS)).unwrap();
    let result = poll_until(&mut nav.future, || false).unwrap();
    assert!(t.finished(nav.generation, result).taken());
    assert!(
        tab_error(&t).is_some_and(|e| e.contains("out of date")),
        "{:?}",
        tab_error(&t)
    );
    assert_eq!(t.guest_progress(), None);
    assert!(matches!(t.render(), PageView::Error(_)), "{:?}", t.render());
    served.module_gate.open();
    run_tasks(&mut t);
    assert_eq!(t.guest_progress(), None);
    assert_eq!(engine.cached_modules(), 0);
    assert_eq!(module_requests(&served), 0);
    served.stream_rest(StreamRest::Serve);
    let nav = t.reload();
    drive(&mut t, nav);
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
}

// ---- stale --------------------------------------------------------------------------------

/// The example's next version: its `Order` gained a field, and it offers its modules built
/// again, so every server function's schema moved on.
fn next_server() -> Server {
    offering(
        &support::v2_server(support::load_order_v2),
        support::next_modules(),
    )
}

/// Clicks refresh on the guest: the navigation it starts, if any.
fn refresh(t: &mut BrowserTab) -> Option<Nav> {
    let tasks = t.click("refresh").unwrap_or_else(|d| panic!("{d}"));
    finish(t, tasks)
}

#[test]
fn a_stale_answer_reloads_the_page_once_per_module_and_never_in_a_loop() {
    let served = Served::start(orders_server());
    let mut t = tab();
    open(&mut t, &served, ACTIONS);
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));

    // The server is updated under the page: its call is answered `stale`, and the page loads
    // again, as a guest of the new build's module, and works.
    served.swap(next_server());
    let reload = refresh(&mut t).expect("a stale answer reloads the page");
    drive(&mut t, Some(reload));
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
    assert!(
        t.notice().is_some_and(|n| n.contains("loaded again")),
        "{:?}",
        t.notice()
    );
    assert!(refresh(&mut t).is_none());
    let (frame, _) = element(&mut t);
    assert!(
        frame.find("status").unwrap().text().contains("Ada"),
        "{}",
        frame.text()
    );

    // Rolled back: the new module's calls are stale, a first time for that module, so the
    // page loads again, now on the first module.
    served.swap(orders_server());
    let reload = refresh(&mut t).expect("the first stale answer for this module reloads");
    drive(&mut t, Some(reload));
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
    assert!(refresh(&mut t).is_none(), "the page matches the server");

    // Updated again: stale again for the first module, which was loaded again once already.
    // This time the page says it is out of date and nothing reloads.
    served.swap(next_server());
    assert!(
        refresh(&mut t).is_none(),
        "a second stale answer for the same module never reloads"
    );
    assert_eq!(t.notice(), Some(rweb_runtime::guest::OUTDATED));
    assert!(refresh(&mut t).is_none());
    assert_eq!(t.notice(), Some(rweb_runtime::guest::OUTDATED));

    // The user loads it again: it matches the server (the new module, marked already) and
    // works; a later stale answer for that module still only says so (the mark is the
    // module's, as in the wasm shell).
    let nav = t.reload();
    drive(&mut t, nav);
    assert!(
        refresh(&mut t).is_none(),
        "the page matches the server again"
    );
    served.swap(orders_server());
    assert!(refresh(&mut t).is_none());
    assert_eq!(t.notice(), Some(rweb_runtime::guest::OUTDATED));
}

#[test]
fn an_older_navigations_module_fetch_never_lands_on_a_newer_one() {
    // The first load's module fetch is answered 404, the second one's with the module; the
    // first fetch's answer is taken while the second fetch is still out.
    let served = Served::start(orders_server());
    served.answer(ModuleAnswer::NotFoundFirst);
    let mut first = started_until(&served, "fetching");
    // The first fetch reached the server (and was given its 404) before the reload starts:
    // which fetch the server sees first does not depend on how the network schedules them.
    // Its answer goes; the second fetch's waits at the gate, so it is still out however the
    // threads are scheduled.
    served.wait_modules(1);
    served.module_gate.open();
    served.wait_modules_passed(1);
    served.module_gate.close();
    let mut second = first.tab.reload().unwrap();
    let reached = poll_until(&mut second.future, || {
        first.tab.guest_progress() == Some(GuestPhase::Fetching)
    });
    assert!(reached.is_none(), "the reload ended before fetching");
    let old = first.nav.take().unwrap();
    finish_overtaken(&mut first.tab, old);
    assert_eq!(first.tab.guest_progress(), Some(GuestPhase::Fetching));
    first.release(&served);
    drive(&mut first.tab, Some(second));
    assert_eq!(first.tab.guest_phase(), Some(GuestPhase::Running));
}

#[test]
fn stopping_the_load_while_the_module_is_fetched_leaves_the_first_frame_not_interactive() {
    // The page arrives and is held; its module's answer waits.
    let served = Served::start(orders_server());
    served.module_gate.close();
    let (mut t, engine) = tab_and_engine();
    let mut nav = t.submit(&served.url(ACTIONS)).unwrap();
    let held = poll_until(&mut nav.future, || {
        held_page(&t).is_some() && t.guest_progress() == Some(GuestPhase::Fetching)
    });
    assert!(
        held.is_none(),
        "the navigation ended before the page was held"
    );
    assert_eq!(Snapshot::of(&t).module_lines().len(), 1);
    t.stop();
    // Its request goes with it, before the navigation is polled again.
    assert!(Snapshot::of(&t).module_lines().is_empty());
    served.module_gate.open();
    finish_overtaken(&mut t, nav);
    assert_eq!(engine.cached_modules(), 0, "nothing was compiled");
    assert!(matches!(
        t.guest_phase(),
        Some(GuestPhase::Failed {
            step: GuestStep::Interrupted,
            ..
        })
    ));
    // Nothing starts it later: the first frame stays, not interactive.
    assert!(!t.has_tasks());
    assert_eq!(t.frame_phase(), Some(FramePhase::Inert));
    let (frame, banner) = element(&mut t);
    assert!(banner.is_some_and(|b| b.contains("not interactive")));
    assert!(frame.find("refresh").is_some(), "{}", frame.text());
    assert!(
        t.notice().is_some_and(|n| n.contains("stopped")),
        "{:?}",
        t.notice()
    );
    assert!(t.click("refresh").is_err());
    assert_eq!(calls(&served), 0);
    // Loading it again starts over.
    let nav = t.reload();
    drive(&mut t, nav);
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
}

/// The page the runtime tab holds for its guest, if it holds one.
fn held_page(t: &BrowserTab) -> Option<rweb_runtime::PageId> {
    let rt = t.runtime_tab()?;
    let instance = rt.borrow();
    match instance.state() {
        TabState::Held { page, .. } => Some(*page),
        _ => None,
    }
}

// ---- the module first, and the page's code never kept ------------------------------------------

#[test]
fn the_module_is_fetched_while_the_pages_props_are_held_back() {
    let served = Served::start(orders_server());
    served.props_gate.close();
    let mut t = tab();
    let mut nav = t.submit(&served.url(ACTIONS)).unwrap();
    // The module is asked for, and compiled, while the props have not left the server.
    let compiled = poll_until(&mut nav.future, || {
        t.guest_progress() == Some(GuestPhase::Starting)
    });
    assert!(
        compiled.is_none(),
        "the navigation ended with its props held back"
    );
    assert_eq!(served.seen(), [Seen::Module]);
    assert!(held_page(&t).is_none(), "the page has not arrived");
    served.props_gate.open();
    let result = poll_until(&mut nav.future, || false).unwrap();
    let next = t.finished(nav.generation, result).next();
    drive(&mut t, next);
    assert_eq!(served.seen(), [Seen::Module, Seen::Props]);
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
    let (frame, _) = element(&mut t);
    assert!(frame.find("refresh").is_some(), "{}", frame.text());
}

/// Whether what `waiting` waits for is there.
fn told(waiting: &mut LocalFuture<()>) -> bool {
    let mut cx = Context::from_waker(Waker::noop());
    waiting.as_mut().poll(&mut cx).is_ready()
}

#[test]
fn whoever_waits_for_a_navigation_is_told_of_what_it_did_before_it_was_handed_out() {
    let served = Served::start(orders_server());
    let mut t = tab();
    let nav = t.submit(&served.url(ACTIONS)).unwrap();
    // It began to load by itself, and may have come as far as its page.
    let mut waiting: LocalFuture<()> = Box::pin(nav.changed());
    assert!(told(&mut waiting));
    let mut waiting: LocalFuture<()> = Box::pin(nav.changed());
    assert!(!told(&mut waiting), "of nothing twice");
}

#[test]
fn whoever_waits_for_a_navigation_is_told_of_each_step_once_when_it_was_made_before_it_waited() {
    let served = Served::start(orders_server());
    let mut m = started_until(&served, "fetching");
    let mut nav = m.nav.take().unwrap();
    // The page is held from here on: only its guest moves.
    let held = poll_until(&mut nav.future, || held_page(&m.tab).is_some());
    assert!(held.is_none());
    assert_eq!(m.tab.guest_progress(), Some(GuestPhase::Fetching));
    let mut waiting: LocalFuture<()> = Box::pin(nav.changed());
    assert!(told(&mut waiting), "of the steps so far");
    let mut waiting: LocalFuture<()> = Box::pin(nav.changed());
    assert!(!told(&mut waiting), "of none twice");

    // The next step, made after somebody asked to be told and before they waited.
    let mut waiting: LocalFuture<()> = Box::pin(nav.changed());
    for _ in 0..rweb_guest::MAX_CONCURRENT_COMPILES {
        m.turns.push(block_on(m.engine.compile_gate().turn()));
    }
    served.module_gate.open();
    let compiling = poll_until(&mut nav.future, || {
        m.tab.guest_progress() == Some(GuestPhase::Compiling)
    });
    assert!(compiling.is_none());
    assert!(told(&mut waiting));

    // And the last ones, made while nobody had asked.
    m.release(&served);
    let result = poll_until(&mut nav.future, || false).unwrap();
    assert_eq!(m.tab.guest_progress(), Some(GuestPhase::Running));
    let mut waiting: LocalFuture<()> = Box::pin(nav.changed());
    assert!(told(&mut waiting));
    let mut waiting: LocalFuture<()> = Box::pin(nav.changed());
    assert!(!told(&mut waiting));
    assert!(m.tab.finished(nav.generation, result).taken());
}

#[test]
fn a_guest_page_stays_held_whether_its_guest_runs_or_not() {
    let served = Served::start(orders_server());
    let mut t = tab();
    open(&mut t, &served, ACTIONS);
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
    // The page is held while its guest runs: the runtime tab keeps no page of its own for it.
    held_page(&t).expect("the page is held while its guest runs");
    assert_eq!(t.runtime_tab().unwrap().borrow().current_page(), None);

    // Its guest failing leaves the page held, not interactive.
    served.answer(ModuleAnswer::NotFound);
    let mut f = tab();
    open(&mut f, &served, ACTIONS);
    assert!(matches!(
        f.guest_phase(),
        Some(GuestPhase::Failed {
            step: GuestStep::Fetch,
            ..
        })
    ));
    held_page(&f).expect("the failed page stays held");
    assert_eq!(f.runtime_tab().unwrap().borrow().current_page(), None);
}

// ---- module bytes kept on disk ----------------------------------------------------------------

/// A directory of its own under the system's temporary directory, removed when dropped.
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "rweb-browser-guest-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The module requests the server saw.
fn module_requests(served: &Served) -> usize {
    served.seen().iter().filter(|s| **s == Seen::Module).count()
}

#[test]
fn a_new_process_starts_the_guest_from_the_bytes_on_disk_and_refetches_bad_ones() {
    let served = Served::start(orders_server());
    let dir = TempDir::new("kept");
    let module = orders_module();
    let hash = rweb_runtime::guest::ModuleHash::of(&module);

    // The first process fetches the module and keeps its bytes.
    let (mut first, _) = process_tab(&dir.0);
    open(&mut first, &served, ACTIONS);
    assert_eq!(first.guest_phase(), Some(GuestPhase::Running));
    assert_eq!(module_requests(&served), 1);
    let store = first.runtime().module_store_dir().expect("a module store");
    let origin = served.origin.clone();
    let path = rweb_runtime::cache::modules::ModuleStore::open(&dir.0, usize::MAX)
        .unwrap()
        .path_of(&origin, &hash);
    assert!(path.starts_with(&store));
    assert_eq!(std::fs::read(&path).unwrap(), module);
    drop(first);

    // The next process starts the guest from them: no request for the module, and it runs.
    let (mut second, engine) = process_tab(&dir.0);
    open(&mut second, &served, ACTIONS);
    assert_eq!(second.guest_phase(), Some(GuestPhase::Running));
    assert_eq!(module_requests(&served), 1, "read from disk");
    assert_eq!(
        engine.cached_modules(),
        1,
        "compiled again in the new process"
    );
    click(&mut second, "refresh");
    let (frame, _) = element(&mut second);
    assert!(
        frame.find("status").unwrap().text().contains("Ada"),
        "{}",
        frame.text()
    );
    drop(second);

    // Bytes that no longer match their hash are removed, the module is fetched, and the
    // fetched bytes are kept in their place.
    let mut bytes = module.clone();
    bytes[100] ^= 0xFF;
    std::fs::write(&path, &bytes).unwrap();
    let (mut third, _) = process_tab(&dir.0);
    open(&mut third, &served, ACTIONS);
    assert_eq!(third.guest_phase(), Some(GuestPhase::Running));
    assert_eq!(module_requests(&served), 2, "fetched again");
    assert_eq!(std::fs::read(&path).unwrap(), module);
}

// ---- the server's first frame ----------------------------------------------------------------

/// The server calls seen so far.
fn calls(served: &Served) -> usize {
    served.seen().iter().filter(|s| **s == Seen::Call).count()
}

/// Starts the actions page in a fresh guest tab, its module's answer held, and polls its
/// navigation until the server's first frame shows.
fn framed(served: &Served) -> (BrowserTab, Nav) {
    served.module_gate.close();
    let mut t = tab();
    let mut nav = t.submit(&served.url(ACTIONS)).unwrap();
    let reached = poll_until(&mut nav.future, || {
        t.frame_phase() == Some(FramePhase::Shown { waiting: 0 })
    });
    assert!(reached.is_none(), "the navigation ended before the frame");
    (t, nav)
}

/// Clicks `key` on the server's first frame: queued, nothing runs.
fn click_framed(t: &mut BrowserTab, key: &str) {
    let tasks = t.click(key).unwrap_or_else(|d| panic!("{d}"));
    assert_eq!(finish(t, tasks).map(|n| n.generation), None);
}

/// Runs `nav` and what follows, checking after each step that the page area is never blank.
fn drive_never_blank(t: &mut BrowserTab, nav: Nav) {
    let mut next = Some(nav);
    while let Some(mut nav) = next.take() {
        let result = poll_until(&mut nav.future, || {
            assert!(
                !matches!(t.render(), PageView::Blank),
                "blank while loading"
            );
            false
        })
        .unwrap();
        assert!(
            !matches!(t.render(), PageView::Blank),
            "blank after the load"
        );
        next = t.finished(nav.generation, result).next();
    }
    while t.has_tasks() {
        assert!(
            !matches!(t.render(), PageView::Blank),
            "blank before a task"
        );
        let tasks = t.tasks();
        if let Some(nav) = finish(t, tasks) {
            drive_never_blank(t, nav);
        }
    }
}

#[test]
fn the_server_s_first_frame_shows_before_the_module_and_a_click_on_it_reaches_the_guest_once() {
    let served = Served::start(orders_server());
    let (mut t, nav) = framed(&served);
    // The page shows, from the server's frame, while the module's answer is still out.
    assert_eq!(t.guest_progress(), Some(GuestPhase::Fetching));
    assert!(t.guest_page().is_none());
    let (frame, banner) = element(&mut t);
    assert_eq!(banner, None);
    assert!(frame.find("refresh").is_some(), "{}", frame.text());
    assert!(
        frame.find("status").unwrap().text().contains("Order #1"),
        "{}",
        frame.text()
    );
    // A click on it waits; nothing reaches the server yet.
    click_framed(&mut t, "refresh");
    assert_eq!(t.frame_phase(), Some(FramePhase::Shown { waiting: 1 }));
    assert_eq!(calls(&served), 0);
    let line = Snapshot::of(&t).first_frame_line().unwrap();
    assert!(line.contains("shown, 1 click waiting"), "{line}");

    served.module_gate.open();
    drive_never_blank(&mut t, nav);
    run_tasks(&mut t);
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
    assert_eq!(
        t.frame_phase(),
        Some(FramePhase::TakenOver(Takeover::Matched {
            by: TakenBy::Guest,
            delivered: 1
        }))
    );
    // Delivered once: one server call, whose answer the guest shows.
    assert_eq!(calls(&served), 1);
    let (frame, _) = element(&mut t);
    assert!(
        frame.find("status").unwrap().text().contains("Ada"),
        "{}",
        frame.text()
    );
    assert_eq!(t.frames_replaced(), 0);
    // Clicks go to the guest now.
    click(&mut t, "refresh");
    assert_eq!(calls(&served), 2);
}

#[test]
fn a_guest_whose_first_frame_differs_replaces_the_server_s_and_its_clicks_are_dropped() {
    // Its start draws "ok", not the actions page; its input does nothing.
    let module = hand_module("(call $snapshot) (i32.const 0)", "(i32.const 0)");
    let served = Served::start(offering(&support::server(), [module]));
    let (mut t, nav) = framed(&served);
    click_framed(&mut t, "refresh");
    served.module_gate.open();
    drive_never_blank(&mut t, nav);
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
    assert_eq!(
        t.frame_phase(),
        Some(FramePhase::TakenOver(Takeover::Replaced {
            by: TakenBy::Guest,
            dropped: 1
        }))
    );
    assert_eq!(t.frames_replaced(), 1);
    let (frame, banner) = element(&mut t);
    assert_eq!(banner, None);
    assert_eq!(frame.text().trim(), "ok");
    // The click never reached it: its start was its only call.
    assert_eq!(t.guest_page().unwrap().calls(), 1);
    let line = Snapshot::of(&t).first_frame_line().unwrap();
    assert!(
        line.contains("replaced by the guest") && line.ends_with("replaced in this tab: 1"),
        "{line}"
    );
    // Not an error: no notice, no banner.
    assert!(t.notice().is_none(), "{:?}", t.notice());
}

#[test]
fn a_guest_that_cannot_start_after_the_frame_showed_leaves_it_and_drops_its_clicks() {
    let module = hand_module("(unreachable)", "(i32.const 0)");
    let served = Served::start(offering(&support::server(), [module]));
    let (mut t, nav) = framed(&served);
    click_framed(&mut t, "refresh");
    served.module_gate.open();
    drive_never_blank(&mut t, nav);
    assert!(matches!(
        t.guest_phase(),
        Some(GuestPhase::Failed {
            step: GuestStep::Start,
            ..
        })
    ));
    // The server's first frame stays, not interactive; the click that waited is dropped.
    assert_eq!(t.frame_phase(), Some(FramePhase::Inert));
    let (frame, banner) = element(&mut t);
    assert!(banner.is_some_and(|b| b.contains("not interactive")));
    assert!(frame.find("refresh").is_some(), "{}", frame.text());
    assert!(!t.has_tasks());
    assert_eq!(calls(&served), 0);
    assert!(t.click("refresh").is_err());
    assert_eq!(calls(&served), 0);
}

#[test]
fn nothing_of_a_framed_page_lands_after_a_navigation_a_stop_or_a_close() {
    let served = Served::start(orders_server());

    // Navigated away: the new page shows, and only it.
    let (mut t, old) = framed(&served);
    click_framed(&mut t, "refresh");
    let new = t.submit(&served.url("/orders/1"));
    served.module_gate.open();
    finish_overtaken(&mut t, old);
    drive(&mut t, new);
    assert_eq!(t.frame_phase(), None);
    assert!(matches!(
        t.render(),
        PageView::Page {
            output: PageOutput::Document(_),
            ..
        }
    ));
    assert_eq!(calls(&served), 0);

    // Stopped once the page is held: the frame stays, not interactive, and the click that
    // waited is dropped.
    let (mut t, mut nav) = framed(&served);
    click_framed(&mut t, "refresh");
    let held = poll_until(&mut nav.future, || held_page(&t).is_some());
    assert!(
        held.is_none(),
        "the navigation ended before the page was held"
    );
    t.stop();
    assert_eq!(t.frame_phase(), Some(FramePhase::Inert));
    served.module_gate.open();
    finish_overtaken(&mut t, nav);
    run_tasks(&mut t);
    let (frame, banner) = element(&mut t);
    assert!(banner.is_some_and(|b| b.contains("not interactive")));
    assert!(
        frame.find("status").unwrap().text().contains("Order #1"),
        "{}",
        frame.text()
    );
    assert_eq!(calls(&served), 0, "the waiting click was dropped");

    // Closed: nothing shows.
    let (mut t, nav) = framed(&served);
    t.close();
    served.module_gate.open();
    finish_overtaken(&mut t, nav);
    assert_eq!(t.frame_phase(), None);
    assert!(matches!(t.load_state(), LoadState::Blank));
    assert!(matches!(t.render(), PageView::Blank));
}

#[test]
fn a_frame_fetched_ahead_shows_at_the_click_and_its_clicks_reach_the_guest_once() {
    let served = Served::start(orders_server());
    let mut t = tab();
    let nav = t.submit(&served.url("/orders/1"));
    drive(&mut t, nav);
    // The actions page's first frame, fetched ahead from the order's page: held, nothing run.
    let held = block_on(t.fetch_ahead(ACTIONS).unwrap());
    assert!(
        matches!(held, rweb_runtime::ahead::AheadPhase::Held { .. }),
        "{held:?}"
    );
    assert!(t.guest_page().is_none());
    assert!(
        !served.seen().contains(&Seen::Module),
        "{:?}",
        served.seen()
    );
    assert_eq!(calls(&served), 0);

    // Followed: the held frame shows at once, before any answer; a click on it waits. The
    // load's own frame (it comes with the props) waits at the gate, so it cannot be there yet
    // however the threads are scheduled.
    served.module_gate.close();
    served.props_gate.close();
    let mut nav = t.follow_link(ACTIONS).unwrap();
    assert_eq!(t.frame_phase(), Some(FramePhase::Ahead { waiting: 0 }));
    let (frame, banner) = element(&mut t);
    assert_eq!(banner, None);
    assert!(
        frame.find("status").unwrap().text().contains("Order #1"),
        "{}",
        frame.text()
    );
    click_framed(&mut t, "refresh");
    assert_eq!(t.frame_phase(), Some(FramePhase::Ahead { waiting: 1 }));

    // The load's own first frame is the same: nothing replaced, the click still waits.
    served.props_gate.open();
    let reached = poll_until(&mut nav.future, || {
        t.frame_phase() == Some(FramePhase::Shown { waiting: 1 })
    });
    assert!(reached.is_none(), "the navigation ended before its frame");
    assert_eq!(t.frames_replaced(), 0);
    assert_eq!(calls(&served), 0);

    // The guest takes over and gets the click, once.
    served.module_gate.open();
    drive_never_blank(&mut t, nav);
    run_tasks(&mut t);
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
    assert_eq!(
        t.frame_phase(),
        Some(FramePhase::TakenOver(Takeover::Matched {
            by: TakenBy::Guest,
            delivered: 1
        }))
    );
    assert_eq!(calls(&served), 1);
    assert_eq!(t.frames_replaced(), 0);
}

#[test]
fn a_page_s_links_and_images_are_read_from_where_it_is_and_its_links_are_fetched_ahead() {
    use rweb_runtime::ahead::{AheadPhase, NotFetched};
    let served = Served::start(orders_server());
    let at = |t: &BrowserTab, src: &str| t.image_path(src).unwrap();

    // Its first frame shows and its guest is on its way: what it names is beside it, and
    // nothing is fetched ahead yet.
    let (mut t, nav) = framed(&served);
    assert_eq!(at(&t, "picture.png"), "/orders/1/picture.png");
    assert!(!t.is_settled());
    assert_eq!(
        t.fetch_ahead("/orders/1").err(),
        Some(NotFetched::NotShowing)
    );

    // It runs: the same, and its links are fetched ahead.
    served.module_gate.open();
    drive(&mut t, Some(nav));
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
    assert!(t.is_settled());
    assert_eq!(at(&t, "picture.png"), "/orders/1/picture.png");
    assert_eq!(at(&t, "?size=2"), "/orders/1/actions?size=2");
    assert_eq!(
        t.fetch_ahead("actions").err(),
        Some(NotFetched::CurrentPage)
    );
    let held = block_on(t.fetch_ahead("../1").unwrap());
    assert!(matches!(held, AheadPhase::Held { .. }), "{held:?}");

    // Followed, the page fetched ahead shows before its load answers, and what it names is
    // beside it, not beside the page it was followed from.
    let nav = t.follow_link("../1").unwrap();
    assert_eq!(t.frame_phase(), Some(FramePhase::Ahead { waiting: 0 }));
    assert_eq!(at(&t, "picture.png"), "/orders/picture.png");
    drive(&mut t, Some(nav));
    assert_eq!(t.address().unwrap().path, "/orders/1");
    assert_eq!(at(&t, "picture.png"), "/orders/picture.png");
}

// ---- the module in the page's own stream -------------------------------------------------------

/// Where the tab's runtime had each guest module from, in order (its transfer log).
fn module_from(t: &BrowserTab) -> Vec<rweb_runtime::guest::ModuleFrom> {
    t.runtime_tab()
        .unwrap()
        .context()
        .stats
        .log()
        .into_iter()
        .filter_map(|e| match e.kind {
            rweb_runtime::transport::TransferKind::Module { from, .. } => Some(from),
            _ => None,
        })
        .collect()
}

/// The `X-Rweb-Guests` value listing the orders module.
fn listing_orders() -> String {
    let mut held = rweb_protocol::http::HeldGuests::new();
    held.push(&rweb_runtime::guest::ModuleHash::of(&orders_module()).0);
    held.to_header()
}

fn bytes_sent(served: &Served) -> usize {
    served.seen().iter().filter(|s| **s == Seen::Bytes).count()
}

/// The page works: a click calls the server function and shows its answer.
fn interactive(t: &mut BrowserTab) {
    click(t, "refresh");
    let (frame, _) = element(t);
    assert!(
        frame.find("status").unwrap().text().contains("Ada"),
        "{}",
        frame.text()
    );
}

#[test]
fn a_first_visit_is_one_request_and_the_page_is_interactive_without_asking_for_the_module() {
    use rweb_runtime::guest::ModuleFrom;
    let served = Served::start(streaming_server());
    let mut t = tab();
    open(&mut t, &served, ACTIONS);
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
    // One request: the page's, saying the client holds none of the origin's modules.
    assert_eq!(served.paths(), [ACTIONS]);
    assert_eq!(served.listed(ACTIONS), [Some(String::new())]);
    assert_eq!(served.seen(), [Seen::Props, Seen::Bytes]);
    assert_eq!(module_from(&t), [ModuleFrom::Stream]);
    assert!(
        producer_line(&t).contains("in the stream"),
        "{}",
        producer_line(&t)
    );
    let lines = Snapshot::of(&t).transfer_lines();
    assert!(
        lines.iter().any(|l| l.contains("guest bytes"))
            && lines.iter().any(|l| l.contains("module  in the stream")),
        "{lines:#?}"
    );
    assert!(
        !lines.iter().any(|l| l.contains("/_rweb/guest/")),
        "{lines:#?}"
    );
    // The server's first frame went before the bytes, and the guest took over from it.
    assert_eq!(
        t.frame_phase(),
        Some(FramePhase::TakenOver(Takeover::Matched {
            by: TakenBy::Guest,
            delivered: 0
        }))
    );
    interactive(&mut t);

    // The same process again: it lists the module and gets no bytes, and the guest runs
    // from memory.
    let nav = t.reload();
    drive(&mut t, nav);
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
    assert_eq!(served.listed(ACTIONS)[1], Some(listing_orders()));
    assert_eq!(bytes_sent(&served), 1);
    assert_eq!(module_requests(&served), 0);
    assert_eq!(module_from(&t).last(), Some(&ModuleFrom::Memory));
    assert!(
        producer_line(&t).contains("from memory"),
        "{}",
        producer_line(&t)
    );
}

#[test]
fn a_new_process_lists_the_module_it_kept_gets_no_bytes_and_fetches_one_that_went_bad() {
    use rweb_runtime::guest::ModuleFrom;
    let served = Served::start(streaming_server());
    let dir = TempDir::new("streamed");
    let module = orders_module();
    let hash = rweb_runtime::guest::ModuleHash::of(&module);

    // The first process has the bytes from the stream, and keeps them on disk.
    let (mut first, _) = process_tab(&dir.0);
    open(&mut first, &served, ACTIONS);
    assert_eq!(first.guest_phase(), Some(GuestPhase::Running));
    assert_eq!((bytes_sent(&served), module_requests(&served)), (1, 0));
    let path = rweb_runtime::cache::modules::ModuleStore::open(&dir.0, usize::MAX)
        .unwrap()
        .path_of(&served.origin, &hash);
    assert_eq!(std::fs::read(&path).unwrap(), module);
    drop(first);

    // The next lists it, gets no bytes, asks for nothing, and runs it from disk.
    let (mut second, _) = process_tab(&dir.0);
    open(&mut second, &served, ACTIONS);
    assert_eq!(second.guest_phase(), Some(GuestPhase::Running));
    assert_eq!(served.listed(ACTIONS)[1], Some(listing_orders()));
    assert_eq!((bytes_sent(&served), module_requests(&served)), (1, 0));
    assert_eq!(module_from(&second), [ModuleFrom::Disk]);
    interactive(&mut second);
    drop(second);

    // Kept bytes that went bad are still listed (by name): no bytes come, the read finds them
    // bad, and the module is fetched from its address, once.
    let mut bad = module.clone();
    bad[100] ^= 0xFF;
    std::fs::write(&path, &bad).unwrap();
    let (mut third, _) = process_tab(&dir.0);
    open(&mut third, &served, ACTIONS);
    assert_eq!(third.guest_phase(), Some(GuestPhase::Running));
    assert_eq!((bytes_sent(&served), module_requests(&served)), (1, 1));
    assert_eq!(module_from(&third), [ModuleFrom::Fetched]);
    assert_eq!(std::fs::read(&path).unwrap(), module);
}

#[test]
fn bytes_that_do_not_arrive_or_do_not_check_are_asked_for_once_and_the_page_ends_as_before() {
    use rweb_runtime::guest::ModuleFrom;
    let served = Served::start(streaming_server());
    for mode in [
        StreamBytes::WrongHash,
        StreamBytes::WrongSize,
        StreamBytes::Garbage,
        StreamBytes::OverLimit,
        StreamBytes::Cut,
        StreamBytes::CutInside,
    ] {
        served.stream_bytes(mode);
        // The module's address answers: the guest runs from the bytes fetched.
        let before = module_requests(&served);
        let mut t = tab();
        open(&mut t, &served, ACTIONS);
        assert_eq!(t.guest_phase(), Some(GuestPhase::Running), "{mode:?}");
        assert_eq!(module_requests(&served), before + 1, "{mode:?}: asked once");
        assert_eq!(module_from(&t), [ModuleFrom::Fetched], "{mode:?}");
        interactive(&mut t);

        // It does not: the page fails as when a fetch fails, after one ask.
        served.answer(ModuleAnswer::NotFound);
        let before = module_requests(&served);
        let t = fails(&served, GuestStep::Fetch);
        assert_eq!(module_requests(&served), before + 1, "{mode:?}: asked once");
        assert!(t.notice().unwrap().contains("404"), "{:?}", t.notice());
        served.answer(ModuleAnswer::Serve);
    }
}

#[test]
fn bytes_of_an_overtaken_navigation_land_nowhere() {
    let served = Served::start(streaming_server());
    served.bytes_gate.close();
    let (mut t, engine) = tab_and_engine();
    let mut first = t.submit(&served.url(ACTIONS)).unwrap();
    // Held, waiting for the bytes that follow the props.
    let held = poll_until(&mut first.future, || {
        held_page(&t).is_some() && t.guest_progress() == Some(GuestPhase::Fetching)
    });
    assert!(
        held.is_none(),
        "the navigation ended before the page was held"
    );
    let mut second = t.submit(&served.url("/orders")).unwrap();
    let result = poll_until(&mut second.future, || false).unwrap();
    served.bytes_gate.open();
    finish_overtaken(&mut t, first);
    let next = t.finished(second.generation, result).next();
    drive(&mut t, next);
    // The newer page shows, as its data; nothing of the older one's module was taken.
    assert_eq!(t.guest_phase(), None);
    assert_eq!(engine.cached_modules(), 0, "nothing was compiled");
    assert_eq!(module_requests(&served), 0, "nothing was asked for");
    assert!(t.address().unwrap().path.starts_with("/orders"));
    assert!(matches!(t.load_state(), LoadState::Ready { .. }));
}

#[test]
fn a_module_over_the_server_s_bound_is_announced_and_fetched() {
    use rweb_runtime::guest::ModuleFrom;
    let served = Served::start(offering_with(
        &support::server(),
        example_modules(),
        ServerConfig::default().with_module_in_stream_limit(1024),
    ));
    let mut t = tab();
    open(&mut t, &served, ACTIONS);
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
    assert_eq!(served.listed(ACTIONS), [Some(String::new())]);
    assert_eq!((bytes_sent(&served), module_requests(&served)), (0, 1));
    assert_eq!(module_from(&t), [ModuleFrom::Fetched]);
    assert!(
        producer_line(&t).contains("fetched"),
        "{}",
        producer_line(&t)
    );
}

// ---- several modules on one origin --------------------------------------------------------------

const DELIVERY: &str = "/orders/1/delivery";
const ABOUT: &str = "/orders/1/about";

fn module_path(module: &[u8]) -> String {
    rweb_protocol::http::guest_path(&rweb_runtime::guest::ModuleHash::of(module).0)
}

/// An engine that counts the compiles it is asked for (each one that is begun).
struct Counting {
    engine: WasmtimeEngine,
    compiles: Rc<Cell<usize>>,
}

impl rweb_runtime::guest::GuestEngine for Counting {
    fn compile(
        &self,
        module: rweb_runtime::guest::VerifiedModule,
    ) -> LocalFuture<
        Result<Rc<dyn rweb_runtime::guest::GuestModule>, rweb_runtime::guest::StopReason>,
    > {
        let compiles = self.compiles.clone();
        let compile = self.engine.compile(module);
        Box::pin(async move {
            compiles.set(compiles.get() + 1);
            compile.await
        })
    }
}

/// Two tabs of one browser (one runtime), and how many compiles its engine was asked for.
fn two_tabs() -> ([BrowserTab; 2], Rc<Cell<usize>>) {
    let compiles = Rc::new(Cell::new(0));
    let engine = Counting {
        engine: WasmtimeEngine::with_time_held().unwrap(),
        compiles: compiles.clone(),
    };
    let runtime = Rc::new(runtime().with_guest_engine(Rc::new(engine)));
    let tabs = [
        BrowserTab::new(runtime.clone()),
        BrowserTab::new(runtime.clone()),
    ];
    (tabs, compiles)
}

/// Loads `path` in both tabs, each until it waits for the module's address, whose answer is
/// held.
fn both_fetching(tabs: &mut [BrowserTab; 2], served: &Served, path: &str) -> [Nav; 2] {
    served.module_gate.close();
    tabs.each_mut().map(|t| {
        let mut nav = t.submit(&served.url(path)).unwrap();
        let ended = poll_until(&mut nav.future, || {
            t.guest_progress() == Some(GuestPhase::Fetching)
        });
        assert!(ended.is_none(), "the navigation ended before `fetching`");
        nav
    })
}

#[test]
fn a_page_of_each_of_two_modules_runs_from_its_own_which_is_had_once() {
    use rweb_runtime::guest::{ModuleFrom, ModuleHash};
    let modules = example_modules();
    let hashes = modules.each_ref().map(|m| ModuleHash::of(m));
    let addresses = modules.each_ref().map(|m| module_path(m));
    let in_stream = ServerConfig::default();
    let at_address = ServerConfig::default().with_module_in_stream_limit(0);
    for (config, from) in [
        (in_stream, ModuleFrom::Stream),
        (at_address, ModuleFrom::Fetched),
    ] {
        let served = Served::start(offering_with(&support::server(), modules.clone(), config));
        let (mut t, engine) = tab_and_engine();
        for (i, page) in [ACTIONS, DELIVERY].into_iter().enumerate() {
            open(&mut t, &served, page);
            assert_eq!(t.guest_phase(), Some(GuestPhase::Running), "{page}");
            assert!(
                producer_line(&t).contains(&hashes[i].to_string()),
                "{}",
                producer_line(&t)
            );
            assert_eq!(module_from(&t).last(), Some(&from));
            assert_eq!(engine.cached_modules(), i + 1);
            // Its page's request listed what was held then: the modules of the pages before.
            let mut held = rweb_protocol::http::HeldGuests::new();
            for hash in &hashes[..i] {
                held.push(&hash.0);
            }
            assert_eq!(served.listed(page), [Some(held.to_header())]);
        }
        // Back on the first: its module is there.
        open(&mut t, &served, ACTIONS);
        assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
        assert_eq!(module_from(&t).last(), Some(&ModuleFrom::Memory));
        assert_eq!(engine.cached_modules(), 2);
        interactive(&mut t);
        // Devtools list both, the one asked for last first.
        assert_eq!(
            Snapshot::of(&t).module_lines(),
            [
                format!("module {}: ready", hashes[0]),
                format!("module {}: ready", hashes[1])
            ]
        );
        let asked: Vec<_> = (served.paths().into_iter())
            .filter(|p| p.starts_with("/_rweb/guest/"))
            .collect();
        match from {
            ModuleFrom::Stream => assert!(asked.is_empty(), "{asked:?}"),
            _ => assert_eq!(asked, addresses),
        }
    }
}

/// The page about an order links to its delivery form, a page of the other module: the link brings
/// that module with the page, and going back finds the first one there.
#[test]
fn a_link_to_a_page_of_the_other_module_is_followed_and_so_is_the_way_back() {
    use rweb_runtime::guest::{ModuleFrom, ModuleHash};
    let hash = |module: Vec<u8>| ModuleHash::of(&module);
    let (orders, fulfillment) = (hash(orders_module()), hash(fulfillment_module()));
    // Followed as it is, or fetched ahead first, as a pointer resting on the link has it.
    for ahead in [false, true] {
        let served = Served::start(streaming_server());
        let (mut t, engine) = tab_and_engine();
        open(&mut t, &served, ABOUT);
        assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
        assert!(producer_line(&t).contains(&orders.to_string()));
        element(&mut t);
        let href = t.link("card").expect("the card is a link");
        assert_eq!(href, DELIVERY);
        if ahead {
            let held = block_on(t.fetch_ahead(&href).unwrap());
            assert!(
                matches!(held, rweb_runtime::ahead::AheadPhase::Held { .. }),
                "{held:?}"
            );
            // The page's frame came ahead of the click; its module did not.
            assert_eq!(module_from(&t), [ModuleFrom::Stream]);
            assert_eq!(engine.cached_modules(), 1);
        }

        let nav = t.follow_link(&href).unwrap();
        drive(&mut t, Some(nav));
        assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
        assert!(producer_line(&t).contains(&fulfillment.to_string()));
        assert_eq!(module_from(&t), [ModuleFrom::Stream; 2]);
        assert_eq!(engine.cached_modules(), 2);
        // The load said which module the tab had: the linking page's.
        let mut held = rweb_protocol::http::HeldGuests::new();
        held.push(&orders.0);
        assert_eq!(
            served.listed(DELIVERY).last(),
            Some(&Some(held.to_header()))
        );
        // The page works, and calls the server as a page of its own module: not `stale`.
        click(&mut t, "save");
        let (page, banner) = element(&mut t);
        assert_eq!(banner, None);
        assert_eq!(
            page.find("outcome").unwrap().text(),
            "Say who receives the order. Choose a delivery window."
        );

        let back = t.back();
        assert!(back.is_some());
        drive(&mut t, back);
        assert_eq!(t.address().unwrap().path, ABOUT);
        assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
        assert!(producer_line(&t).contains(&orders.to_string()));
        assert_eq!(module_from(&t).last(), Some(&ModuleFrom::Memory));
        click(&mut t, "note");
        let (page, _) = element(&mut t);
        assert_eq!(page.find("opened").unwrap().text(), "Opened 1 times.");
        assert_eq!(module_requests(&served), 0);
        assert_eq!(engine.cached_modules(), 2);
    }
}

#[test]
fn two_tabs_that_need_one_module_at_once_share_its_fetch_and_its_compile() {
    use rweb_runtime::guest::ModuleFrom;
    let served = Served::start(orders_server());
    let (mut tabs, compiles) = two_tabs();
    let navs = both_fetching(&mut tabs, &served, ACTIONS);
    let hash = rweb_runtime::guest::ModuleHash::of(&orders_module());
    for t in &tabs {
        assert_eq!(
            Snapshot::of(t).module_lines(),
            [format!("module {hash}: fetching")]
        );
    }
    served.module_gate.open();
    for (t, nav) in tabs.iter_mut().zip(navs) {
        drive(t, Some(nav));
        assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
        interactive(t);
    }
    assert_eq!(module_requests(&served), 1);
    assert_eq!(compiles.get(), 1);
    // The first asked for it; the second found it there.
    assert_eq!(module_from(&tabs[0]), [ModuleFrom::Fetched]);
    assert_eq!(module_from(&tabs[1]), [ModuleFrom::Memory]);
}

#[test]
fn the_first_stream_that_brings_a_module_serves_the_tabs_that_wait_for_their_own() {
    use rweb_runtime::guest::ModuleFrom;
    let served = Served::start(streaming_server());
    // Both pages came, each with the module's bytes to follow.
    served.bytes_gate.close();
    let (mut tabs, compiles) = two_tabs();
    let navs = both_fetching(&mut tabs, &served, ACTIONS);
    served.bytes_gate.open();
    for (t, nav) in tabs.iter_mut().zip(navs) {
        drive(t, Some(nav));
        assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
        interactive(t);
    }
    assert_eq!((module_requests(&served), compiles.get()), (0, 1));
    assert_eq!(module_from(&tabs[0]), [ModuleFrom::Stream]);
    assert_eq!(module_from(&tabs[1]), [ModuleFrom::Memory]);
}

#[test]
fn a_tab_whose_module_another_brought_does_not_keep_the_bytes_of_its_own_stream() {
    use rweb_runtime::guest::{ModuleFrom, ModuleHash};
    let served = Served::start(streaming_server());
    let (mut tabs, _) = two_tabs();
    // Both ask before the module is there, so each stream carries it.
    let [first, second] = tabs
        .each_mut()
        .map(|t| t.submit(&served.url(ACTIONS)).unwrap());
    drive(&mut tabs[0], Some(first));
    // The second tab reads its answer only now, and waits for no bytes.
    drive(&mut tabs[1], Some(second));
    assert_eq!(tabs[1].guest_phase(), Some(GuestPhase::Running));
    assert_eq!(module_from(&tabs[1]), [ModuleFrom::Memory]);
    assert_eq!(bytes_sent(&served), 2);
    let hash = ModuleHash::of(&orders_module());
    for t in &tabs {
        let kept = t.runtime_tab().unwrap().streamed_module(&hash.0);
        assert_eq!(block_on(kept), None);
    }
}

/// Drives the navigations of both tabs together, as a window does, to their ends.
fn drive_both(tabs: &mut [BrowserTab; 2], navs: [Nav; 2]) {
    let generations = navs.each_ref().map(|n| n.generation);
    let mut futures = navs.map(|n| n.future);
    let mut results = [None, None];
    let results = block_on(std::future::poll_fn(move |cx| {
        for (future, result) in futures.iter_mut().zip(&mut results) {
            if result.is_none()
                && let Poll::Ready(r) = future.as_mut().poll(cx)
            {
                *result = Some(r);
            }
        }
        if results.iter().any(Option::is_none) {
            return Poll::Pending;
        }
        Poll::Ready(std::mem::take(&mut results).map(Option::unwrap))
    }));
    for ((t, generation), result) in tabs.iter_mut().zip(generations).zip(results) {
        let next = t.finished(generation, result).next();
        drive(t, next);
    }
}

#[test]
fn two_tabs_whose_streams_break_off_ask_the_module_s_address_once_for_both() {
    use rweb_runtime::guest::ModuleFrom;
    let served = Served::start(streaming_server());
    served.stream_bytes(StreamBytes::Cut);
    let both = |answer, asked| {
        served.answer(answer);
        served.bytes_gate.close();
        let (mut tabs, compiles) = two_tabs();
        let navs = both_fetching(&mut tabs, &served, ACTIONS);
        served.bytes_gate.open();
        served.module_gate.open();
        drive_both(&mut tabs, navs);
        assert_eq!(module_requests(&served), asked);
        (tabs, compiles.get())
    };
    // It answers: both run. Whichever stream ended first asked.
    let (mut tabs, compiles) = both(ModuleAnswer::Serve, 1);
    assert_eq!(compiles, 1);
    let mut from: Vec<_> = tabs.iter().flat_map(module_from).collect();
    from.sort_by_key(|f| *f == ModuleFrom::Memory);
    assert_eq!(from, [ModuleFrom::Fetched, ModuleFrom::Memory]);
    for t in &mut tabs {
        assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
        interactive(t);
    }
    // It does not: both say so, also the one whose stream ended after that.
    let (tabs, compiles) = both(ModuleAnswer::NotFound, 2);
    assert_eq!(compiles, 0);
    for t in &tabs {
        assert!(
            matches!(
                t.guest_phase(),
                Some(GuestPhase::Failed {
                    step: GuestStep::Fetch,
                    ..
                })
            ),
            "{:?}",
            t.guest_phase()
        );
    }
}

#[test]
fn a_tab_whose_stream_breaks_off_after_the_address_gave_nothing_says_so() {
    use rweb_runtime::transport::TransferKind;
    let served = Served::start(streaming_server());
    served.stream_bytes(StreamBytes::Cut);
    served.answer(ModuleAnswer::NotFound);
    served.module_gate.close();
    let (mut tabs, _) = two_tabs();
    // The first tab's stream broke off: it asked the address, whose answer waits.
    let mut first = tabs[0].submit(&served.url(ACTIONS)).unwrap();
    let ended = poll_until(&mut first.future, || module_requests(&served) == 1);
    assert!(ended.is_none(), "the navigation ended before it asked");
    // The second waits for its own stream.
    served.bytes_gate.close();
    let mut second = tabs[1].submit(&served.url(ACTIONS)).unwrap();
    let ended = poll_until(&mut second.future, || {
        tabs[1].guest_progress() == Some(GuestPhase::Fetching)
    });
    assert!(ended.is_none(), "the navigation ended before `fetching`");
    // The address gives nothing. The second's stream may still bring the module, for both.
    served.module_gate.open();
    let stats = tabs[0].runtime_tab().unwrap().context().stats.clone();
    let ended = poll_until(&mut first.future, || {
        let mut log = stats.log().into_iter();
        log.any(|e| matches!(e.kind, TransferKind::Answer { status: 404, .. }))
    });
    assert!(ended.is_none(), "it waits for the other's stream");
    for t in &tabs {
        assert_eq!(t.guest_progress(), Some(GuestPhase::Fetching));
    }
    // It does not.
    served.bytes_gate.open();
    drive_both(&mut tabs, [first, second]);
    for t in &tabs {
        assert!(
            matches!(
                t.guest_phase(),
                Some(GuestPhase::Failed { step: GuestStep::Fetch, ref reason }) if reason.contains("404")
            ),
            "{:?}",
            t.guest_phase()
        );
    }
    assert_eq!(module_requests(&served), 1);
}

#[test]
fn a_tab_closed_while_two_share_a_fetch_leaves_the_other_its_module() {
    let served = Served::start(orders_server());
    let (mut tabs, compiles) = two_tabs();
    let [first, second] = both_fetching(&mut tabs, &served, ACTIONS);
    // The tab that asked for it goes. The request stays: the other waits for it.
    tabs[0].close();
    assert_eq!(Snapshot::of(&tabs[1]).module_lines().len(), 1);
    served.module_gate.open();
    drive(&mut tabs[1], Some(second));
    finish_overtaken(&mut tabs[0], first);
    assert_eq!(tabs[1].guest_phase(), Some(GuestPhase::Running));
    interactive(&mut tabs[1]);
    assert_eq!((module_requests(&served), compiles.get()), (1, 1));
}

#[test]
fn a_failure_two_tabs_shared_is_tried_again_by_the_next_load_alone() {
    let served = Served::start(orders_server());
    served.answer(ModuleAnswer::NotFound);
    let (mut tabs, compiles) = two_tabs();
    let navs = both_fetching(&mut tabs, &served, ACTIONS);
    // Its request is there, and got its `404`, which waits.
    served.wait_modules(1);
    served.module_gate.open();
    for (t, nav) in tabs.iter_mut().zip(navs) {
        drive(t, Some(nav));
        assert!(
            matches!(
                t.guest_phase(),
                Some(GuestPhase::Failed { step: GuestStep::Fetch, ref reason }) if reason.contains("404")
            ),
            "{:?}",
            t.guest_phase()
        );
        let lines = Snapshot::of(t).module_lines();
        assert!(
            lines.len() == 1 && lines[0].contains(": failed (") && lines[0].contains("404"),
            "{lines:?}"
        );
    }
    assert_eq!((module_requests(&served), compiles.get()), (1, 0));
    // A page of the other module is not concerned.
    served.answer(ModuleAnswer::Serve);
    open(&mut tabs[0], &served, DELIVERY);
    assert_eq!(tabs[0].guest_phase(), Some(GuestPhase::Running));
    assert_eq!((module_requests(&served), compiles.get()), (2, 1));
    // The next load of the page asks again, and the one after has it.
    for t in &mut tabs {
        open(t, &served, ACTIONS);
        assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
        interactive(t);
        assert_eq!(module_requests(&served), 3);
    }
}

#[test]
fn deployments_that_change_one_module_leave_the_pages_of_the_other_as_they_are() {
    let built = |orders, fulfillment| {
        let modules = [
            built_again(orders_module(), orders),
            built_again(fulfillment_module(), fulfillment),
        ];
        offering(&support::server(), modules)
    };
    let served = Served::start(built(1, 1));
    let mut t = tab();
    open(&mut t, &served, ACTIONS);
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
    let loads = || served.paths().iter().filter(|p| *p == ACTIONS).count();
    // The other module is built again, twice: the page's calls still match the server's.
    for version in [2, 3] {
        served.swap(built(1, version));
        interactive(&mut t);
        assert_eq!(t.notice(), None);
        assert_eq!(loads(), 1, "never loaded again");
    }
    // Its own is: the page loads again, once, and works.
    served.swap(built(2, 3));
    let reload = refresh(&mut t).expect("a stale answer reloads the page");
    drive(&mut t, Some(reload));
    assert_eq!(t.guest_phase(), Some(GuestPhase::Running));
    assert_eq!(loads(), 2);
    interactive(&mut t);
    assert_eq!(module_requests(&served), 2, "the module of each version");
}
