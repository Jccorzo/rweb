//! Waiting, on the test's thread, for work that other threads wake.

use std::any::type_name;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

/// How long nothing may move before a wait is called a deadlock: far longer than the engine
/// takes over anything here.
const HUNG: Duration = Duration::from_secs(60);

/// The waiting thread, and whether something woke it since it last looked.
struct Unpark(std::thread::Thread, AtomicBool);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.1.store(true, Ordering::Release);
        self.0.unpark();
    }
}

/// Polls `f` on this thread, parking between polls until something wakes it. When nothing does
/// for a minute the test fails, naming `f`: a deadlock guard only.
#[track_caller]
pub fn block_on<F: Future>(f: F) -> F::Output {
    block_on_within(HUNG, f)
}

/// [`block_on`] with another guard, for the guard's own test.
#[track_caller]
pub fn block_on_within<F: Future>(hung: Duration, f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let unpark = Arc::new(Unpark(std::thread::current(), AtomicBool::new(false)));
    let waker = Waker::from(unpark.clone());
    let mut cx = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        let deadline = Instant::now() + hung;
        while !unpark.1.swap(false, Ordering::Acquire) {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(
                !left.is_zero(),
                "deadlock guard: nothing woke `{}` for {hung:?}",
                type_name::<F>()
            );
            std::thread::park_timeout(left);
        }
    }
}

#[test]
#[should_panic(
    expected = "deadlock guard: nothing woke `core::future::pending::Pending<()>` for 0ns"
)]
fn a_wait_that_nothing_ends_fails_and_names_what_it_waits_for() {
    block_on_within(Duration::ZERO, std::future::pending::<()>());
}
