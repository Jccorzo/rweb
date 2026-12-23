//! Being called again after a time (`docs/GUEST.md`, section 4): the browser keeps the time, and
//! calls the page when it comes. A page needs no capability for it.
//!
//! ```ignore
//! cx.spawn(async move |cx| {
//!     let minute = rweb::timer::every(Duration::from_secs(60));
//!     while minute.next().await.is_ok() {
//!         state.update(cx, |state, cx| {
//!             state.age += 1;
//!             cx.notify();
//!         });
//!     }
//! })
//! .detach();
//! ```
//!
//! A page runs only so many timers at once ([`MAX`]), and none shorter than [`SHORTEST`]. One that
//! is not shown (its tab is behind another) is not called: each timer whose time came meanwhile
//! comes once when it is shown again, however often it would have. A page that has to know how
//! long that was asks its server for the time.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::future::poll_fn;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::task::{Poll, Waker};
use std::time::Duration;

use rweb_view::guest::{Command, Response, timer};
use rweb_view::vocab::Outcome;

use crate::guest::{failure, requests};
use crate::watch::Waits;

/// The most timers of a page that run at once: one more ends with an error.
pub const MAX: usize = timer::MAX;

/// The shortest time a timer waits: a shorter one waits this long.
pub const SHORTEST: Duration = Duration::from_millis(timer::MIN_MS as u64);

/// What is known of one timer the browser runs.
#[derive(Debug, Default)]
pub(crate) struct Slot {
    /// Its time came, and nobody was told yet.
    came: Cell<bool>,
    /// It is over, and why if that was not to be.
    over: RefCell<Option<Result<(), String>>>,
    waker: RefCell<Option<Waker>>,
}

impl Slot {
    /// The browser answered the request that started it: it runs no more.
    pub(crate) fn done(&self, answer: &Response) {
        *self.over.borrow_mut() = Some(match answer.known_outcome() {
            Some(Outcome::Ok) => Ok(()),
            _ => Err(failure(answer)),
        });
        self.wake();
    }

    fn wake(&self) {
        if let Some(waker) = self.waker.borrow_mut().take() {
            waker.wake();
        }
    }
}

/// The time of timer `number` came: whoever waits for it goes on. One the page let go of meanwhile
/// is nobody's.
pub(crate) fn came(number: NonZeroU32) {
    let requests = requests();
    let slot = requests.and_then(|r| r.timers.borrow().get(&number.get()).cloned());
    if let Some(slot) = slot {
        slot.came.set(true);
        slot.wake();
    }
}

/// A timer that comes every time its period passes ([`every`]). Its clones are the same timer, for
/// the task that waits for it and the handler that stops it; it stops when the last one goes.
#[derive(Clone)]
pub struct Every(Rc<Running>);

struct Running {
    slot: Rc<Slot>,
    /// Its number, once the browser was asked for it.
    number: Option<NonZeroU32>,
}

impl fmt::Debug for Every {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Every").field(&self.0.number).finish()
    }
}

impl Every {
    fn start(time: Duration, repeats: bool) -> Self {
        let slot = Rc::new(Slot::default());
        let after_ms = u32::try_from(time.as_millis()).unwrap_or(u32::MAX);
        let number = requests().map(|requests| {
            let number = requests.send(Command::StartTimer { after_ms, repeats });
            let mut timers = requests.timers.borrow_mut();
            timers.insert(number.get(), slot.clone());
            number
        });
        if number.is_none() {
            let nowhere = Response::new(NonZeroU32::MIN, Outcome::Unsupported, Vec::new());
            slot.done(&nowhere);
        }
        Self(Rc::new(Running { slot, number }))
    }

    /// Waits until its time comes. When it came more than once since it was last asked, that is
    /// once. An error says why it never will: it was stopped, or the browser runs no more timers
    /// for the page, or none at all, as on the server.
    pub async fn next(&self) -> Result<(), String> {
        let slot = &self.0.slot;
        poll_fn(|cx| {
            if slot.came.replace(false) {
                return Poll::Ready(Ok(()));
            }
            if let Some(over) = &*slot.over.borrow() {
                let over = over.clone();
                return Poll::Ready(over.and(Err("the timer is over".into())));
            }
            *slot.waker.borrow_mut() = Some(cx.waker().clone());
            Waits::Host.note();
            Poll::Pending
        })
        .await
    }

    /// Stops it: whoever waits for it gets an error now, also when its time came already.
    pub fn stop(&self) {
        self.0.stop();
    }
}

impl Running {
    fn stop(&self) {
        // Without a call that runs, the page is gone, and its timers with it.
        let (Some(timer), Some(requests)) = (self.number, requests()) else {
            return;
        };
        if requests.timers.borrow_mut().remove(&timer.get()).is_none() {
            return;
        }
        requests.send(Command::StopTimer { timer });
        self.slot.came.set(false);
        *self.slot.over.borrow_mut() = Some(Err("the timer was stopped".into()));
        self.slot.wake();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Waits `time`. An error says why it did not: see [`Every::next`].
pub async fn after(time: Duration) -> Result<(), String> {
    Every::start(time, false).next().await
}

/// A timer that comes every `time`, first once it passed: [`Every::next`] waits for each. Ask for
/// it in a task or a handler: a page's render runs for other reasons too.
pub fn every(time: Duration) -> Every {
    Every::start(time, true)
}
