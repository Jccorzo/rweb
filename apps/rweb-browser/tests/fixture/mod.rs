//! The interactive pages of `tests/fixture-guest` for the browser's tests, served by the
//! runtime's scripted server: the guest module (built once per test process by the build
//! tool), the page stream that announces it, a tab whose runtime runs guests, and a way to
//! drive what the tab starts (a navigation, the guest's fetch, compile and start, a click's
//! tasks) to its end.

#![allow(dead_code)]

use std::future::Future;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use rweb_browser::embedder::BrowserEmbedder;
use rweb_browser::tab::{BrowserTab, Nav};
use rweb_protocol::frame::StreamFlags;
use rweb_protocol::http::guest_path;
use rweb_protocol::payload::{GuestBytes, GuestInput, GuestModule, RouteHeader};
use rweb_protocol::{CapabilityMask, Frame, FrameEncoder};
use rweb_runtime::guest::ModuleHash;
use rweb_runtime::{Runtime, RuntimeLimits};

use super::support::{Answer, Server};

/// The fixture's guest module, built once per test process, never by several tests at once.
pub fn module() -> &'static [u8] {
    static MODULE: OnceLock<Vec<u8>> = OnceLock::new();
    MODULE.get_or_init(|| {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        rweb_guest_build::build("rweb-fixture-guest", &workspace)
            .unwrap_or_else(|e| panic!("{e}"))
            .bytes
    })
}

/// The stream of a page of route `route` (one of the fixture's) that its guest runs, asking
/// for `caps`: the module's announcement (its bytes at their address), the route header and
/// the guest's input (no props, no server functions).
pub fn page_stream(route: &str, caps: CapabilityMask) -> Vec<u8> {
    stream_of(module(), route, caps)
}

/// [`page_stream`], of a page that the module `bytes` runs.
pub fn stream_of(bytes: &[u8], route: &str, caps: CapabilityMask) -> Vec<u8> {
    let mut enc = FrameEncoder::new(StreamFlags::NONE);
    enc.push(&Frame::GuestModule(GuestModule {
        module: ModuleHash::of(bytes).0,
        size: bytes.len() as u32,
        contract: rweb_view::guest::CONTRACT,
        level: rweb_view::vocab::LEVEL,
        bytes: GuestBytes::Address,
    }))
    .unwrap();
    enc.push(&Frame::RouteHeader(RouteHeader {
        target: route.to_owned(),
        capabilities: caps,
    }))
    .unwrap();
    let input = postcard::to_allocvec(&rweb::guest::PageInput::default()).unwrap();
    enc.push(&Frame::GuestInput(GuestInput { input })).unwrap();
    let mut out = enc.take_bytes();
    out.extend(enc.finish().unwrap());
    out
}

/// Answers `path` on `server` once with the page of route `route`, and the module at its
/// address once.
pub fn serve(server: &Server, path: &str, route: &str, caps: CapabilityMask) {
    serve_page(server, path, route, caps);
    serve_module(server);
}

/// Answers `path` on `server` once with the page of route `route` (its module already held,
/// or served on its own).
pub fn serve_page(server: &Server, path: &str, route: &str, caps: CapabilityMask) {
    server.answer(path, Answer::frames(&page_stream(route, caps)));
}

/// Answers the module's address on `server` once.
pub fn serve_module(server: &Server) {
    serve_bytes(server, module());
}

/// Answers the address of the module `bytes` on `server` once.
pub fn serve_bytes(server: &Server, bytes: &[u8]) {
    server.answer(
        &guest_path(&ModuleHash::of(bytes).0),
        Answer::full(200, "application/wasm", bytes),
    );
}

/// A runtime as the browser makes it over `server`, with a guest engine of its own.
pub fn runtime(server: &Server, embedder: Rc<BrowserEmbedder>) -> Rc<Runtime> {
    Rc::new(
        rweb_browser::runtime(
            Rc::new(server.clone()),
            embedder,
            RuntimeLimits::DEFAULT,
            None,
        )
        .with_guest_engine(Rc::new(
            rweb_guest::WasmtimeEngine::with_time_held().unwrap(),
        )),
    )
}

/// Drives `f` on this thread, parking between wakes (the guest engine compiles and runs on
/// threads of its own). The deadline is a deadlock guard only.
pub fn block_on<F: Future>(f: F) -> F::Output {
    block_on_serving(f, || {})
}

/// [`block_on`], calling `pending` each time `f` waits (to answer what it asked the window
/// for, say).
pub fn block_on_serving<F: Future>(f: F, mut pending: impl FnMut()) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut f = std::pin::pin!(f);
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        pending();
        assert!(Instant::now() < deadline, "deadlock guard: nothing moved");
        std::thread::park_timeout(Duration::from_secs(1));
    }
}

/// Runs `nav` (and what it continues as) to its end, then the page's tasks, as the window
/// does.
pub fn drive(tab: &mut BrowserTab, nav: Nav) {
    let mut next = Some(nav);
    while let Some(nav) = next.take() {
        let result = block_on(nav.future);
        next = tab.finished(nav.generation, result).next();
    }
    if let Some(nav) = run_tasks(tab) {
        drive(tab, nav);
    }
}

/// Runs the page's tasks until it has none, or until they start a navigation (returned).
pub fn run_tasks(tab: &mut BrowserTab) -> Option<Nav> {
    while tab.has_tasks() {
        let tasks = tab.tasks();
        let result = block_on(tasks.future);
        if let Some(nav) = tab.tasks_done(tasks.tab, result) {
            return Some(nav);
        }
    }
    None
}

/// Clicks `key` and runs the tasks that follow: the navigation they start, if any (not
/// driven).
pub fn click(tab: &mut BrowserTab, key: &str) -> Option<Nav> {
    tab.render();
    let tasks = tab.click(key).unwrap_or_else(|d| panic!("{d}"));
    let result = block_on(tasks.future);
    if let Some(nav) = tab.tasks_done(tasks.tab, result) {
        return Some(nav);
    }
    run_tasks(tab)
}
