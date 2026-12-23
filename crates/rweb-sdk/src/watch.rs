//! Waiting for something to change on the server, in a page that runs there.
//!
//! A task of a page that runs on the server (`runs = server`) keeps the answer to the user's last
//! event open while it waits for work of its own: a query, a payment. A task that waits for a
//! change that may never come is another thing. It says so with [`watch`]: the answer ends, the
//! page is no longer busy, and when the change comes the page goes on by itself and what it draws
//! reaches the browser (`docs/SERVER.md`, "Changes with no event").
//!
//! ```
//! use rweb::prelude::*;
//! # mod store {
//! #     #[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
//! #     pub enum Status { Placed, Sent }
//! #     pub async fn status_other_than(_: u64, _: Status) -> Status { Status::Sent }
//! # }
//! # use store::Status;
//! /// The order's status once it is no longer `seen`.
//! #[server]
//! async fn status_after(id: u64, seen: Status) -> Result<Status, RpcError> {
//!     Ok(rweb::watch(store::status_other_than(id, seen)).await)
//! }
//! ```
//!
//! What is awaited is the app's own: a channel, a database's notification, a timer.
//!
//! Outside a page that runs on the server [`watch`] only awaits what it is given: a server function
//! called over HTTP answers when the change comes, and not before.

use std::cell::Cell;
use std::future::Future;
use std::pin::pin;

/// What a task whose last poll was pending waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Waits {
    /// Work of its own (a server function's query, a timer).
    Work,
    /// An answer from the page's host, or one of the timers it runs ([`crate::timer`]).
    Host,
    /// Something that may change on the server ([`watch`]).
    Change,
}

thread_local! {
    /// What the task polled now waits for, as far as its futures said.
    static WAITS: Cell<Waits> = const { Cell::new(Waits::Work) };
}

impl Waits {
    /// Says what the task polled now waits for. Of several things, one that is no work of its own
    /// decides, and a change before an answer.
    pub(crate) fn note(self) {
        WAITS.with(|w| w.set(w.get().max(self)));
    }

    /// Runs `poll`, one poll of a task, and says what the task waits for if it is pending.
    pub(crate) fn of<T>(poll: impl FnOnce() -> T) -> (T, Self) {
        WAITS.with(|w| w.set(Self::Work));
        let out = poll();
        (out, WAITS.with(Cell::get))
    }
}

/// Awaits `change`, something that may change on the server and may not: see the module
/// documentation. A page with a task that waits here is not busy because of it.
///
/// The task that awaits this waits for the change even if it awaits other work beside it.
pub async fn watch<F: Future>(change: F) -> F::Output {
    let mut change = pin!(change);
    std::future::poll_fn(|cx| {
        let polled = change.as_mut().poll(cx);
        if polled.is_pending() {
            Waits::Change.note();
        }
        polled
    })
    .await
}
