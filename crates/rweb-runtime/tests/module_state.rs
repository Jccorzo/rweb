//! A guest module's state in the runtime: what pages of several tabs that need one module share
//! (one request, one compile, one outcome), what each of them hears, what happens when one goes
//! or crashes or a source of the bytes gives nothing, that a failure is not handed on, and how
//! many modules are known.
//!
//! The pages are futures polled by hand, each only when something woke it, as an executor would.

mod support;

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Wake, Waker};

use rweb_protocol::frame::Compressed;
use rweb_protocol::http::guest_path;
use rweb_runtime::guest::{
    GuestEngine, GuestInstance, GuestModule, InstanceLimits, ModuleFetchError, ModuleFrom,
    ModuleHash, StopReason, VerifiedModule,
};
use rweb_runtime::module_state::{
    Awaiting, MAX_SETTLED_MODULES, ModuleError, ModuleState, ModuleStep, Wanted,
};
use rweb_runtime::transport::{
    FetchError, FetchErrorKind, LocalFuture, TransferKind, TransferStats,
};
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use support::*;

use ModuleStep::Verified;

const OTHER: &str = "http://other.test";
const STREAM: ModuleStep = ModuleStep::Awaiting(Awaiting::Stream);
const ADDRESS: ModuleStep = ModuleStep::Awaiting(Awaiting::Address);

// ---- the engine -----------------------------------------------------------------------------

/// A value that comes when the test gives it, and what waits for it.
struct Later<T>(Rc<RefCell<(Given<T>, Option<Waker>)>>);

enum Given<T> {
    Nothing,
    Value(T),
    /// The next poll panics.
    Fault,
}

impl<T> Clone for Later<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> Later<T> {
    fn new() -> Self {
        Self(Rc::new(RefCell::new((Given::Nothing, None))))
    }

    fn give(&self, value: T) {
        self.is(Given::Value(value));
    }

    /// The next poll of it panics, as a fault in an engine would.
    fn breaks(&self) {
        self.is(Given::Fault);
    }

    fn is(&self, given: Given<T>) {
        let waker = {
            let mut s = self.0.borrow_mut();
            s.0 = given;
            s.1.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    /// Whether something still waits for it.
    fn wanted(&self) -> bool {
        Rc::strong_count(&self.0) > 1
    }
}

impl<T> Future for Later<T> {
    type Output = T;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        let mut s = self.0.borrow_mut();
        match std::mem::replace(&mut s.0, Given::Nothing) {
            Given::Value(v) => Poll::Ready(v),
            Given::Fault => panic!("a fault in the engine"),
            Given::Nothing => {
                s.1 = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

type Compiled = Result<Rc<dyn GuestModule>, StopReason>;

/// A compile the engine was asked for, and its answer.
type Asked = (ModuleHash, Later<Compiled>);

/// An engine whose compiles end when the test says.
#[derive(Clone, Default)]
struct Engine {
    compiles: Rc<RefCell<Vec<Asked>>>,
}

impl Engine {
    fn asked(&self) -> usize {
        self.compiles.borrow().len()
    }

    fn compile(&self, n: usize) -> Later<Compiled> {
        self.compiles.borrow()[n].1.clone()
    }

    /// Ends the compile numbered `n`.
    fn done(&self, n: usize) {
        self.compile(n).give(Ok(Rc::new(Module)));
    }
}

impl GuestEngine for Engine {
    fn compile(&self, module: VerifiedModule) -> LocalFuture<Compiled> {
        let answer = Later::new();
        self.compiles
            .borrow_mut()
            .push((module.hash(), answer.clone()));
        Box::pin(answer)
    }
}

/// A compiled module nobody runs.
struct Module;

impl GuestModule for Module {
    fn instantiate(
        &self,
        _: InstanceLimits,
    ) -> LocalFuture<Result<Rc<dyn GuestInstance>, StopReason>> {
        unreachable!("no page runs here")
    }
}

// ---- the pages ------------------------------------------------------------------------------

/// Whether a page was woken since it was last polled.
struct Woken(AtomicBool);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::Release);
    }
}

/// A page that asks for a module: what it heard, and what it got.
struct Page {
    ask: Option<LocalFuture<Outcome>>,
    woken: Arc<Woken>,
    heard: Rc<RefCell<Vec<ModuleStep>>>,
    got: Option<Outcome>,
    stats: TransferStats,
}

type Outcome = Result<Rc<dyn GuestModule>, ModuleError>;

impl Page {
    fn error(&self) -> Option<ModuleError> {
        match self.got.as_ref()? {
            Ok(_) => None,
            Err(e) => Some(e.clone()),
        }
    }

    fn module(&self) -> &Rc<dyn GuestModule> {
        match self.got.as_ref().expect("an outcome") {
            Ok(m) => m,
            Err(e) => panic!("no module: {e}"),
        }
    }

    fn heard(&self) -> Vec<ModuleStep> {
        self.heard.borrow().clone()
    }

    /// Where its transfer log says its module came from.
    fn logged(&self) -> Vec<ModuleFrom> {
        let log = self.stats.log().into_iter();
        log.filter_map(|e| match e.kind {
            TransferKind::Module { from, .. } => Some(from),
            _ => None,
        })
        .collect()
    }

    fn leaves(&mut self) {
        self.ask = None;
    }
}

/// Polls each of `pages` that was woken, until none is.
fn turn(pages: &mut [&mut Page]) {
    let mut polled = true;
    let mut rounds = 0;
    while std::mem::take(&mut polled) {
        rounds += 1;
        assert!(rounds < 100, "the pages wake each other for ever");
        for page in &mut *pages {
            let Some(ask) = &mut page.ask else { continue };
            if !page.woken.0.swap(false, Ordering::AcqRel) {
                continue;
            }
            polled = true;
            let waker = Waker::from(page.woken.clone());
            if let Poll::Ready(got) = ask.as_mut().poll(&mut Context::from_waker(&waker)) {
                page.got = Some(got);
                page.ask = None;
            }
        }
    }
}

/// Polls `page`, whose poll panics, and drops it, as the browser does with a page that crashed.
fn crashes(page: &mut Page) {
    let mut ask = page.ask.take().expect("a page that still waits");
    let waker = Waker::from(page.woken.clone());
    let cx = &mut Context::from_waker(&waker);
    let polled = catch_unwind(AssertUnwindSafe(|| ask.as_mut().poll(cx).is_ready()));
    assert!(polled.is_err(), "its poll did not panic");
}

struct Setup {
    rt: Rc<Runtime>,
    server: Server,
    engine: Engine,
}

fn setup() -> Setup {
    let server = Server::default();
    let engine = Engine::default();
    let rt = Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    )
    .with_guest_engine(Rc::new(engine.clone()));
    Setup {
        rt: Rc::new(rt),
        server,
        engine,
    }
}

/// The bytes of a module (the runtime only checks them against their hash).
fn module(seed: u8) -> Vec<u8> {
    (0..300u32)
        .map(|i| seed.wrapping_add((i % 7) as u8))
        .collect()
}

impl Setup {
    /// A page of `origin` whose stream announced `module` at `size` bytes, with its bytes where
    /// `bytes` says: in its stream they are what `stream` resolves with. `goes_on` answers each
    /// step it hears.
    fn page_with(
        &self,
        origin: &'static str,
        module: &[u8],
        size: usize,
        stream: Option<Later<Option<Compressed>>>,
        goes_on: impl Fn(ModuleStep) -> bool + 'static,
    ) -> Page {
        let rt = self.rt.clone();
        let hash = ModuleHash::of(module);
        let heard: Rc<RefCell<Vec<ModuleStep>>> = Rc::default();
        let (hears, stats) = (heard.clone(), TransferStats::default());
        let log = stats.clone();
        let ask = Box::pin(async move {
            let wanted = Wanted {
                origin,
                hash,
                size,
                bytes: if stream.is_some() {
                    Awaiting::Stream
                } else {
                    Awaiting::Address
                },
            };
            let bytes = async move {
                match stream {
                    Some(bytes) => bytes.await,
                    None => unreachable!("polled only when the announcement says they follow"),
                }
            };
            let step = |s| {
                hears.borrow_mut().push(s);
                goes_on(s)
            };
            rt.compiled_module(wanted, bytes, &log, step).await
        });
        Page {
            ask: Some(ask),
            woken: Arc::new(Woken(AtomicBool::new(true))),
            heard,
            got: None,
            stats,
        }
    }

    /// A page whose module is at its address.
    fn page(&self, module: &[u8]) -> Page {
        self.page_with(ORIGIN, module, module.len(), None, |_| true)
    }

    /// A page whose stream carries the module, when the test gives the bytes.
    fn streaming(&self, module: &[u8]) -> (Page, Later<Option<Compressed>>) {
        let bytes = Later::new();
        let page = self.page_with(ORIGIN, module, module.len(), Some(bytes.clone()), |_| true);
        (page, bytes)
    }

    fn state(&self, module: &[u8]) -> ModuleState {
        self.rt.module_state(ORIGIN, ModuleHash::of(module))
    }

    /// The answer of `module`'s address, whose body the test feeds.
    fn answers(&self, module: &[u8]) -> Pipe {
        let (mut answer, pipe) = Answer::fed();
        answer.headers = vec![("content-type".into(), "application/wasm".into())];
        self.server
            .answer(&guest_path(&ModuleHash::of(module).0), answer);
        pipe
    }

    fn requests(&self, module: &[u8]) -> usize {
        self.server
            .requests_to(&guest_path(&ModuleHash::of(module).0))
    }
}

/// Answers with `bytes`, and that is all of it.
fn feed(pipe: &Pipe, bytes: &[u8]) {
    pipe.push(bytes);
    pipe.close();
}

/// Why `came`, what the address of `module` answered, is not the module.
fn refused(module: &[u8], came: &[u8]) -> ModuleError {
    let e = VerifiedModule::verify(ModuleHash::of(module), came.to_vec(), usize::MAX).unwrap_err();
    ModuleError::Fetch(ModuleFetchError::Verify(e))
}

// ---- sharing --------------------------------------------------------------------------------

#[test]
fn two_pages_at_once_share_one_request_and_one_compile() {
    let s = setup();
    let m = module(1);
    let body = s.answers(&m);
    assert_eq!(s.state(&m), ModuleState::Absent);
    let (mut a, mut b) = (s.page(&m), s.page(&m));
    turn(&mut [&mut a, &mut b]);
    assert_eq!(s.state(&m), ModuleState::Fetching);
    assert_eq!(s.requests(&m), 1);
    assert_eq!(s.engine.asked(), 0);
    feed(&body, &m);
    turn(&mut [&mut a, &mut b]);
    assert_eq!(s.state(&m), ModuleState::Compiling(ModuleFrom::Fetched));
    assert_eq!(s.engine.asked(), 1);
    assert!(a.got.is_none() && b.got.is_none());
    s.engine.done(0);
    turn(&mut [&mut a, &mut b]);
    assert_eq!(s.state(&m), ModuleState::Ready);
    // The one compiled module, for both.
    assert!(Rc::ptr_eq(a.module(), b.module()));
    assert_eq!((s.requests(&m), s.engine.asked()), (1, 1));
    // The page that asked first fetched it; the other found it in memory.
    assert_eq!(a.heard(), [ADDRESS, Verified(ModuleFrom::Fetched)]);
    assert_eq!(b.heard(), [ADDRESS, Verified(ModuleFrom::Memory)]);
    assert_eq!(a.logged(), [ModuleFrom::Fetched]);
    assert_eq!(b.logged(), [ModuleFrom::Memory]);
    assert_eq!((a.stats.requests(), b.stats.requests()), (1, 0));
}

#[test]
fn a_page_that_asks_while_it_compiles_shares_that() {
    let s = setup();
    let m = module(1);
    feed(&s.answers(&m), &m);
    let mut a = s.page(&m);
    turn(&mut [&mut a]);
    assert_eq!(s.state(&m), ModuleState::Compiling(ModuleFrom::Fetched));
    let (mut b, bytes) = s.streaming(&m);
    turn(&mut [&mut a, &mut b]);
    // It never waited for its stream.
    assert_eq!(b.heard(), [Verified(ModuleFrom::Memory)]);
    s.engine.done(0);
    // Whichever of them is polled first.
    turn(&mut [&mut b, &mut a]);
    assert!(Rc::ptr_eq(a.module(), b.module()));
    assert_eq!(s.engine.asked(), 1);
    assert!(!bytes.wanted(), "its stream's bytes are not waited for");
}

#[test]
fn a_module_that_is_ready_is_had_again_without_a_request() {
    let s = setup();
    let m = module(1);
    feed(&s.answers(&m), &m);
    let mut a = s.page(&m);
    turn(&mut [&mut a]);
    s.engine.done(0);
    turn(&mut [&mut a]);
    let mut b = s.page(&m);
    turn(&mut [&mut b]);
    // The engine is asked: the code is its to keep.
    assert_eq!(s.state(&m), ModuleState::Compiling(ModuleFrom::Memory));
    s.engine.done(1);
    turn(&mut [&mut b]);
    assert_eq!(s.state(&m), ModuleState::Ready);
    assert_eq!(b.heard(), [Verified(ModuleFrom::Memory)]);
    assert_eq!(s.requests(&m), 1);
}

#[test]
fn modules_are_an_origin_s_own() {
    let s = setup();
    let m = module(1);
    let path = guest_path(&ModuleHash::of(&m).0);
    for origin in [ORIGIN, OTHER] {
        s.server.answer_url(
            &format!("{origin}{path}"),
            Answer::full(200, "application/wasm", &m),
        );
    }
    let mut a = s.page(&m);
    let mut b = s.page_with(OTHER, &m, m.len(), None, |_| true);
    turn(&mut [&mut a, &mut b]);
    // Neither page hears of the other's.
    assert_eq!(a.heard(), [ADDRESS, Verified(ModuleFrom::Fetched)]);
    assert_eq!(b.heard(), [ADDRESS, Verified(ModuleFrom::Fetched)]);
    assert_eq!(s.server.requests.borrow().len(), 2);
    s.engine
        .compile(1)
        .give(Err(StopReason::Invalid("no".into())));
    turn(&mut [&mut a, &mut b]);
    let hash = ModuleHash::of(&m);
    assert_eq!(s.rt.module_state(OTHER, hash).name(), "failed");
    assert_eq!(s.rt.module_state(ORIGIN, hash).name(), "compiling");
    assert_eq!(s.rt.module_states(ORIGIN).len(), 1);
}

// ---- where the bytes come from --------------------------------------------------------------

#[test]
fn the_first_stream_that_brings_the_bytes_ends_the_wait_of_every_page() {
    let s = setup();
    let m = module(1);
    let ((mut a, of_a), (mut b, of_b)) = (s.streaming(&m), s.streaming(&m));
    turn(&mut [&mut a, &mut b]);
    assert_eq!(s.state(&m), ModuleState::Fetching);
    // The second page's stream is the first with them.
    of_b.give(Some(compress(&m)));
    turn(&mut [&mut a, &mut b]);
    assert_eq!(s.state(&m), ModuleState::Compiling(ModuleFrom::Stream));
    s.engine.done(0);
    turn(&mut [&mut a, &mut b]);
    assert!(Rc::ptr_eq(a.module(), b.module()));
    assert_eq!(a.heard(), [STREAM, Verified(ModuleFrom::Memory)]);
    assert_eq!(b.heard(), [STREAM, Verified(ModuleFrom::Stream)]);
    assert_eq!((s.requests(&m), s.engine.asked()), (0, 1));
    assert!(!of_a.wanted());
}

#[test]
fn a_stream_without_bytes_that_check_leaves_its_page_the_address_once() {
    let m = module(1);
    for came in [None, Some(compress(&module(2))), Some(compress(b"short"))] {
        let s = setup();
        let ((mut a, of_a), (mut b, of_b)) = (s.streaming(&m), s.streaming(&m));
        let body = s.answers(&m);
        turn(&mut [&mut a, &mut b]);
        assert_eq!(s.requests(&m), 0);
        of_a.give(came.clone());
        turn(&mut [&mut a, &mut b]);
        assert_eq!(s.requests(&m), 1);
        assert_eq!(a.heard(), [STREAM, ADDRESS]);
        assert_eq!(b.heard(), [STREAM], "it still waits for its own");
        of_b.give(came);
        turn(&mut [&mut a, &mut b]);
        assert_eq!(s.requests(&m), 1, "asked once");
        assert_eq!(b.heard(), [STREAM, ADDRESS]);
        feed(&body, &m);
        turn(&mut [&mut a, &mut b]);
        s.engine.done(0);
        turn(&mut [&mut a, &mut b]);
        assert!(Rc::ptr_eq(a.module(), b.module()));
        assert_eq!(s.engine.asked(), 1);
    }
}

#[test]
fn a_stream_that_is_faster_than_the_address_ends_its_request() {
    let s = setup();
    let m = module(1);
    let body = s.answers(&m);
    let mut a = s.page(&m);
    let (mut b, of_b) = s.streaming(&m);
    turn(&mut [&mut a, &mut b]);
    assert_eq!(s.requests(&m), 1);
    of_b.give(Some(compress(&m)));
    turn(&mut [&mut a, &mut b]);
    assert_eq!(a.heard(), [ADDRESS, Verified(ModuleFrom::Memory)]);
    assert!(!body.wanted(), "the answer is not read any more");
    s.engine.done(0);
    turn(&mut [&mut a, &mut b]);
    assert!(Rc::ptr_eq(a.module(), b.module()));
}

#[test]
fn an_address_that_failed_fails_the_module_only_when_no_stream_may_bring_it() {
    let m = module(1);
    // The other page's stream brings the bytes: both have the module.
    let s = setup();
    let body = s.answers(&m);
    let mut a = s.page(&m);
    let (mut b, of_b) = s.streaming(&m);
    turn(&mut [&mut a, &mut b]);
    feed(&body, b"not it");
    turn(&mut [&mut a, &mut b]);
    assert_eq!(s.state(&m), ModuleState::Fetching);
    assert!(a.got.is_none());
    of_b.give(Some(compress(&m)));
    turn(&mut [&mut a, &mut b]);
    s.engine.done(0);
    turn(&mut [&mut a, &mut b]);
    assert!(Rc::ptr_eq(a.module(), b.module()));
    // It ends without them, or its page goes: there is nowhere left.
    for goes in [false, true] {
        let s = setup();
        let body = s.answers(&m);
        let mut a = s.page(&m);
        let (mut b, of_b) = s.streaming(&m);
        turn(&mut [&mut a, &mut b]);
        feed(&body, b"not it");
        turn(&mut [&mut a, &mut b]);
        assert!(a.got.is_none());
        if goes {
            b.leaves();
        } else {
            of_b.give(None);
        }
        turn(&mut [&mut a, &mut b]);
        let refused = refused(&m, b"not it");
        assert_eq!(a.error(), Some(refused.clone()));
        assert_eq!(b.error(), (!goes).then(|| refused.clone()));
        // It heard where its stream left it before it heard that there was nothing.
        assert_eq!(
            b.heard(),
            if goes {
                vec![STREAM]
            } else {
                vec![STREAM, ADDRESS]
            }
        );
        assert_eq!(s.state(&m), ModuleState::Failed(refused));
        assert_eq!(s.requests(&m), 1, "never asked twice");
    }
}

// ---- pages that go --------------------------------------------------------------------------

#[test]
fn the_page_that_asked_first_goes_and_the_others_have_the_module() {
    let s = setup();
    let m = module(1);
    let body = s.answers(&m);
    let (mut a, mut b, mut c) = (s.page(&m), s.page(&m), s.page(&m));
    turn(&mut [&mut a, &mut b, &mut c]);
    // While it is fetched, the page whose request it is.
    a.leaves();
    feed(&body, &m);
    assert!(!a.woken.0.load(Ordering::Acquire), "nothing wakes it");
    turn(&mut [&mut b, &mut c]);
    assert_eq!(s.state(&m), ModuleState::Compiling(ModuleFrom::Fetched));
    // While it compiles.
    b.leaves();
    s.engine.done(0);
    turn(&mut [&mut c]);
    assert!(c.got.as_ref().unwrap().is_ok());
    assert_eq!(c.heard(), [ADDRESS, Verified(ModuleFrom::Memory)]);
    assert_eq!((s.requests(&m), s.engine.asked()), (1, 1));
}

#[test]
fn the_last_page_that_goes_takes_the_work_along() {
    let s = setup();
    let m = module(1);
    let body = s.answers(&m);
    let (mut a, mut b) = (s.page(&m), s.page(&m));
    turn(&mut [&mut a, &mut b]);
    a.leaves();
    assert_eq!(s.state(&m), ModuleState::Fetching);
    assert!(body.wanted());
    b.leaves();
    assert_eq!(s.state(&m), ModuleState::Absent);
    assert!(!body.wanted(), "the request is dropped");
    assert!(s.rt.module_states(ORIGIN).is_empty());
    // The next one starts over.
    feed(&s.answers(&m), &m);
    let mut c = s.page(&m);
    turn(&mut [&mut c]);
    assert_eq!(s.requests(&m), 2);
    assert_eq!(c.heard(), [ADDRESS, Verified(ModuleFrom::Fetched)]);
    // While it compiles, likewise; its bytes are the runtime's by then.
    let compile = s.engine.compile(0);
    // The engine's record of it, this one, and the run's.
    assert_eq!(Rc::strong_count(&compile.0), 3);
    c.leaves();
    assert_eq!(s.state(&m), ModuleState::Absent);
    assert_eq!(Rc::strong_count(&compile.0), 2, "the compile is dropped");
    let mut d = s.page(&m);
    turn(&mut [&mut d]);
    assert_eq!(d.heard(), [Verified(ModuleFrom::Memory)]);
    assert_eq!((s.requests(&m), s.engine.asked()), (2, 2));
}

#[test]
fn a_page_that_says_to_stop_gets_nothing_and_asks_for_nothing_more() {
    let s = setup();
    let m = module(1);
    // At the address, which is not asked then.
    let mut a = s.page_with(ORIGIN, &m, m.len(), None, |_| false);
    turn(&mut [&mut a]);
    assert_eq!(a.error(), Some(ModuleError::LeftOff));
    assert_eq!(s.requests(&m), 0);
    assert_eq!(s.state(&m), ModuleState::Absent);
    // After its stream, likewise.
    let bytes = Later::new();
    let mut a = s.page_with(ORIGIN, &m, m.len(), Some(bytes.clone()), |step| {
        step == STREAM
    });
    turn(&mut [&mut a]);
    bytes.give(None);
    turn(&mut [&mut a]);
    assert_eq!(a.error(), Some(ModuleError::LeftOff));
    assert_eq!(s.requests(&m), 0);
    // Once the bytes came: another page is not concerned.
    let body = s.answers(&m);
    let mut a = s.page_with(ORIGIN, &m, m.len(), None, |step| step == ADDRESS);
    let mut b = s.page(&m);
    turn(&mut [&mut a, &mut b]);
    feed(&body, &m);
    turn(&mut [&mut a, &mut b]);
    assert_eq!(a.error(), Some(ModuleError::LeftOff));
    s.engine.done(0);
    turn(&mut [&mut b]);
    assert!(b.got.unwrap().is_ok());
}

#[test]
fn without_an_engine_there_is_no_module() {
    let server = Server::default();
    let rt = Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    );
    let wanted = Wanted {
        origin: ORIGIN,
        hash: ModuleHash([1; 32]),
        size: 8,
        bytes: Awaiting::Address,
    };
    let stats = TransferStats::default();
    let got = run(rt.compiled_module(wanted, std::future::pending(), &stats, |_| true));
    assert_eq!(got.err(), Some(ModuleError::NoEngine));
    assert!(server.requests.borrow().is_empty());
}

// ---- pages that crash -----------------------------------------------------------------------

#[test]
fn a_page_that_crashes_as_it_carries_the_compile_on_ends_it_for_the_others() {
    let s = setup();
    let m = module(1);
    feed(&s.answers(&m), &m);
    let (mut a, mut b) = (s.page(&m), s.page(&m));
    turn(&mut [&mut a, &mut b]);
    assert_eq!(s.state(&m), ModuleState::Compiling(ModuleFrom::Fetched));
    s.engine.compile(0).breaks();
    crashes(&mut a);
    turn(&mut [&mut b]);
    let lost = ModuleError::Compile(StopReason::Engine("the compile was given up".into()));
    assert_eq!(b.error(), Some(lost.clone()));
    assert_eq!(s.state(&m), ModuleState::Failed(lost));
    // The next page compiles it again.
    let mut c = s.page(&m);
    turn(&mut [&mut c]);
    s.engine.done(1);
    turn(&mut [&mut c]);
    assert!(c.got.as_ref().unwrap().is_ok());
    assert_eq!((s.requests(&m), s.engine.asked()), (1, 2));
}

#[test]
fn a_page_that_crashes_as_it_carries_the_request_on_leaves_the_others_their_streams() {
    let m = module(1);
    for comes in [true, false] {
        let s = setup();
        let body = s.answers(&m);
        let (mut a, mut b) = (s.page(&m), s.page(&m));
        let (mut c, of_c) = s.streaming(&m);
        turn(&mut [&mut a, &mut b, &mut c]);
        body.breaks();
        crashes(&mut a);
        turn(&mut [&mut b, &mut c]);
        assert_eq!(s.state(&m), ModuleState::Fetching);
        assert!(b.got.is_none() && c.got.is_none());
        of_c.give(comes.then(|| compress(&m)));
        turn(&mut [&mut b, &mut c]);
        if comes {
            s.engine.done(0);
            turn(&mut [&mut b, &mut c]);
            assert!(Rc::ptr_eq(b.module(), c.module()));
        } else {
            let lost = FetchError::new(FetchErrorKind::Other, "the request was given up");
            let lost = ModuleFetchError::Fetch(lost);
            let lost = ModuleError::Fetch(lost);
            assert_eq!(b.error(), Some(lost.clone()));
            assert_eq!(c.error(), Some(lost.clone()));
            assert_eq!(s.state(&m), ModuleState::Failed(lost));
        }
        assert_eq!(s.requests(&m), 1);
    }
}

// ---- failures -------------------------------------------------------------------------------

#[test]
fn a_failed_fetch_is_shared_and_the_next_page_starts_over() {
    let s = setup();
    let m = module(1);
    let body = s.answers(&m);
    let (mut a, mut b) = (s.page(&m), s.page(&m));
    turn(&mut [&mut a, &mut b]);
    feed(&body, &module(2));
    turn(&mut [&mut a, &mut b]);
    let wrong = refused(&m, &module(2));
    assert_eq!(a.error(), Some(wrong.clone()));
    assert_eq!(b.error(), Some(wrong.clone()));
    assert_eq!(s.state(&m), ModuleState::Failed(wrong));
    assert_eq!((s.requests(&m), s.engine.asked()), (1, 0));
    assert_eq!(a.heard(), [ADDRESS]);
    // It is still not there for the next page, which asks for itself.
    s.server.answer(
        &guest_path(&ModuleHash::of(&m).0),
        Answer::full(404, "text/plain", b"not found"),
    );
    let mut c = s.page(&m);
    turn(&mut [&mut c]);
    let gone = ModuleError::Fetch(ModuleFetchError::Status(404));
    assert_eq!(c.error(), Some(gone.clone()));
    assert_eq!(s.state(&m), ModuleState::Failed(gone));
    // The page that asks once it is has it.
    let body = s.answers(&m);
    let mut d = s.page(&m);
    turn(&mut [&mut d]);
    assert_eq!(s.state(&m), ModuleState::Fetching, "the failure is gone");
    feed(&body, &m);
    turn(&mut [&mut d]);
    s.engine.done(0);
    turn(&mut [&mut d]);
    assert!(d.got.as_ref().unwrap().is_ok());
    assert_eq!(s.state(&m), ModuleState::Ready);
    assert_eq!(s.requests(&m), 3);
}

#[test]
fn a_failed_compile_is_shared_and_the_next_page_compiles_again() {
    let s = setup();
    let m = module(1);
    feed(&s.answers(&m), &m);
    let mut a = s.page(&m);
    turn(&mut [&mut a]);
    let refused = StopReason::Invalid("not today".into());
    // The other page asks, and the compile ends before it is polled again.
    let mut b = s.page(&m);
    turn(&mut [&mut b]);
    s.engine.compile(0).give(Err(refused.clone()));
    turn(&mut [&mut a, &mut b]);
    let failed = ModuleError::Compile(refused);
    assert_eq!(a.error(), Some(failed.clone()));
    assert_eq!(b.error(), Some(failed.clone()));
    assert_eq!(s.state(&m), ModuleState::Failed(failed));
    let mut c = s.page(&m);
    turn(&mut [&mut c]);
    s.engine.done(1);
    turn(&mut [&mut c]);
    assert!(c.got.as_ref().unwrap().is_ok());
    // Its bytes were right: they are not asked for again.
    assert_eq!((s.requests(&m), s.engine.asked()), (1, 2));
}

#[test]
fn a_page_hears_that_the_bytes_came_even_when_the_compile_ended_by_then() {
    for answer in [true, false] {
        let s = setup();
        let m = module(1);
        let body = s.answers(&m);
        let (mut a, mut b) = (s.page(&m), s.page(&m));
        turn(&mut [&mut a, &mut b]);
        feed(&body, &m);
        // Only the first page is polled until it is done.
        turn(&mut [&mut a]);
        if answer {
            s.engine.done(0);
        } else {
            s.engine
                .compile(0)
                .give(Err(StopReason::Invalid("no".into())));
        }
        turn(&mut [&mut a]);
        assert_eq!(b.heard(), [ADDRESS]);
        turn(&mut [&mut b]);
        assert_eq!(b.heard(), [ADDRESS, Verified(ModuleFrom::Memory)]);
        assert_eq!(b.got.as_ref().unwrap().is_ok(), answer);
    }
}

#[test]
fn an_outcome_is_its_own_run_s_when_another_has_begun_since() {
    let s = setup();
    let m = module(1);
    let body = s.answers(&m);
    let (mut a, mut b) = (s.page(&m), s.page(&m));
    turn(&mut [&mut a, &mut b]);
    feed(&body, b"cut");
    // The run ends, and only one of its pages is polled before a third starts the next.
    turn(&mut [&mut a]);
    assert!(a.error().is_some());
    let body = s.answers(&m);
    let mut c = s.page(&m);
    turn(&mut [&mut c]);
    assert_eq!(s.state(&m), ModuleState::Fetching);
    turn(&mut [&mut b]);
    assert_eq!(b.error(), a.error(), "the outcome it waited for");
    assert_eq!(s.state(&m), ModuleState::Fetching, "the next goes on");
    feed(&body, &m);
    turn(&mut [&mut c]);
    s.engine.done(0);
    turn(&mut [&mut c]);
    assert!(c.got.unwrap().is_ok());
}

#[test]
fn a_page_that_asks_after_the_address_failed_has_it_asked_again() {
    let s = setup();
    let m = module(1);
    s.server.answer(
        &guest_path(&ModuleHash::of(&m).0),
        Answer::full(503, "text/plain", b"busy"),
    );
    // The run goes on after the address failed: one of its pages waits for its stream.
    let (mut a, of_a) = s.streaming(&m);
    let mut b = s.page(&m);
    turn(&mut [&mut a, &mut b]);
    assert_eq!((s.requests(&m), s.state(&m)), (1, ModuleState::Fetching));
    assert!(b.got.is_none());
    // Its page is loaded again, and another is opened: by now the address has the module.
    b.leaves();
    let body = s.answers(&m);
    let (mut again, mut c) = (s.page(&m), s.page(&m));
    turn(&mut [&mut again, &mut c, &mut a]);
    assert_eq!(s.requests(&m), 2, "asked again, once for both");
    feed(&body, &m);
    turn(&mut [&mut again, &mut c, &mut a]);
    assert_eq!(s.state(&m), ModuleState::Compiling(ModuleFrom::Fetched));
    // The page that waits for its stream is not of their run: without the bytes it has what the
    // address said to its own.
    of_a.give(None);
    turn(&mut [&mut again, &mut c, &mut a]);
    let busy = ModuleError::Fetch(ModuleFetchError::Status(503));
    assert_eq!(a.error(), Some(busy));
    assert_eq!(s.state(&m), ModuleState::Compiling(ModuleFrom::Fetched));
    s.engine.done(0);
    turn(&mut [&mut again, &mut c]);
    assert!(Rc::ptr_eq(again.module(), c.module()));
    assert_eq!(s.state(&m), ModuleState::Ready);
}

// ---- the bound ------------------------------------------------------------------------------

#[test]
fn the_modules_asked_for_last_are_known_and_those_on_their_way() {
    let s = setup();
    let on_its_way = module(200);
    let body = s.answers(&on_its_way);
    let mut waits = s.page(&on_its_way);
    turn(&mut [&mut waits]);
    let compiled = Cell::new(0);
    let ready = |n: u8| {
        let m = module(n);
        if s.requests(&m) == 0 {
            feed(&s.answers(&m), &m);
        }
        let mut page = s.page(&m);
        turn(&mut [&mut page]);
        s.engine.done(compiled.replace(compiled.get() + 1));
        turn(&mut [&mut page]);
        assert!(page.got.unwrap().is_ok(), "{n}");
    };
    let bound = u8::try_from(MAX_SETTLED_MODULES).unwrap();
    for n in 0..bound {
        ready(n);
    }
    assert_eq!(s.state(&module(0)), ModuleState::Ready);
    // The first is asked for again, then one more module: the second goes.
    ready(0);
    ready(bound);
    assert_eq!(s.state(&module(0)), ModuleState::Ready);
    assert_eq!(s.state(&module(1)), ModuleState::Absent);
    assert_eq!(s.state(&module(2)), ModuleState::Ready);
    // One on its way is not one of them, however long ago it was asked for.
    assert_eq!(s.state(&on_its_way), ModuleState::Fetching);
    let known = s.rt.module_states(ORIGIN);
    assert_eq!(known.len(), MAX_SETTLED_MODULES + 1);
    // The one asked for last is first.
    assert_eq!(known[0].0, ModuleHash::of(&module(bound)));
    assert_eq!(known[1].0, ModuleHash::of(&module(0)));
    assert_eq!(known.last().unwrap().0, ModuleHash::of(&on_its_way));
    feed(&body, &on_its_way);
    turn(&mut [&mut waits]);
    assert_eq!(s.state(&on_its_way).name(), "compiling");
}

#[test]
fn a_module_that_failed_counts_toward_the_bound() {
    let s = setup();
    for n in 0..40 {
        let m = module(n);
        s.server.answer(
            &guest_path(&ModuleHash::of(&m).0),
            Answer::full(404, "text/plain", b"not found"),
        );
        let mut page = s.page(&m);
        turn(&mut [&mut page]);
        assert!(page.error().is_some(), "{n}");
    }
    assert_eq!(s.rt.module_states(ORIGIN).len(), MAX_SETTLED_MODULES);
    assert_eq!(s.state(&module(39)).name(), "failed");
}

#[test]
fn the_bound_is_of_every_origin_together() {
    let s = setup();
    let origins = [ORIGIN, OTHER, "http://third.test"];
    for origin in origins {
        for n in 0..10 {
            let m = module(n);
            let path = guest_path(&ModuleHash::of(&m).0);
            s.server.answer_url(
                &format!("{origin}{path}"),
                Answer::full(404, "text/plain", b"not found"),
            );
            let mut page = s.page_with(origin, &m, m.len(), None, |_| true);
            turn(&mut [&mut page]);
            assert!(page.error().is_some(), "{origin} {n}");
        }
    }
    // The last origin's ten, and what is left of the bound for the one before it.
    let known = origins.map(|o| s.rt.module_states(o).len());
    assert_eq!(known, [0, MAX_SETTLED_MODULES - 10, 10]);
}
