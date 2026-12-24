//! The browser has its thread between two turns of a long answer.
//!
//! What a turn is, the driver says ([`rweb_host::guest::TURN_BYTES`]): after one its work is
//! pending, and has asked already to be polled again ([`in_turns`]), or is over and says so
//! ([`listen`]). What runs that work in a browser goes on with it before the task it is in is over,
//! and the browser draws and hears the user only between two tasks. So these go on in a later one
//! ([`Platform::next_task`]). Work that waits for something else goes on as soon as that is there, as
//! any other.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Wake, Waker, ready};

use rweb_host::LocalFuture;
use rweb_host::guest::GuestDriver;

use crate::platform::Platform;

/// The waker of one poll: wakes `waker`, and keeps that it was asked to.
struct Asked {
    waker: Waker,
    again: AtomicBool,
}

impl Wake for Asked {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.again.store(true, Ordering::SeqCst);
        self.waker.wake_by_ref();
    }
}

/// `work` of the driver, each turn of it in a task of its own.
pub(crate) async fn in_turns(platform: &dyn Platform, work: impl Future<Output = ()>) {
    let mut work = pin!(work);
    let mut task: Option<LocalFuture<()>> = None;
    std::future::poll_fn(|cx| {
        loop {
            if let Some(next) = &mut task {
                ready!(next.as_mut().poll(cx));
                task = None;
            }
            let asked = Arc::new(Asked {
                waker: cx.waker().clone(),
                again: AtomicBool::new(false),
            });
            let waker = Waker::from(asked.clone());
            let polled = work.as_mut().poll(&mut Context::from_waker(&waker));
            if polled.is_ready() || !asked.again.load(Ordering::SeqCst) {
                return polled;
            }
            task = Some(platform.next_task());
        }
    })
    .await;
}

/// Waits for what the page draws by itself and shows it ([`GuestDriver::listen`]); after a turn of
/// that it is over in a later task, since the next may be there already.
pub(crate) async fn listen(platform: &dyn Platform, driver: &GuestDriver) {
    if driver.listen().await {
        platform.next_task().await;
    }
}
