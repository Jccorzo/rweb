//! Pages driven by their server, over the runtime's network: the rules of such a page (its
//! exchange with its server, one request at a time, retried once; its answers' bounds; its
//! leave) are [`rweb_host::server_page`]'s, and what is here carries its bytes with the
//! runtime's fetcher, timer and transfer log, and keeps its leaves for the embedder to send.
//!
//! Such a page is a guest page whose instance is remote ([`Runtime::open_server_page`]): the
//! same driver, the same checks and the same requests as any other ([`crate::guest`]).
//!
//! When the page goes while its server still has it, a leave is queued for the embedder to
//! send ([`Runtime::take_departures`]): best effort, never waited for.

use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Duration;

use rweb_protocol::cookie::SiteContext;
use rweb_view::guest::answer::AnswerLimits;

use rweb_host::server_page::{
    AnswerBody, ServerAnswer, ServerLink, ServerPageLimits, ServerRequest, remote_module,
};

use crate::Runtime;
use crate::context::TabContext;
use crate::guest::{GuestPage, GuestPageInfo};
use crate::transport::{Body, Credentials, LocalFuture, Method, Request, TransferStats};

pub use rweb_host::server_page::ServerPageStart;

/// The most leaves queued for the embedder ([`Runtime::take_departures`]); older ones go.
pub const MAX_DEPARTURES: usize = 16;

/// A timer the embedder gives the runtime ([`Runtime::set_timer`]): a future that resolves
/// after the duration. Without one, an answer is bounded only by the fetcher's own timeouts.
pub type Timer = Rc<dyn Fn(std::time::Duration) -> LocalFuture<()>>;

impl Runtime {
    /// A page of `origin` driven by its server, in a context of its own: a guest page
    /// ([`GuestPage`]) whose instance is the page's instance on its server, started from
    /// `start` (see the module documentation). Nothing is sent until it is settled and has
    /// input.
    pub fn open_server_page(
        &self,
        origin: &str,
        info: GuestPageInfo,
        start: ServerPageStart,
    ) -> Result<GuestPage, crate::BadOrigin> {
        let ctx = self.new_context(origin)?;
        let limits = &self.shared.limits;
        let limits = ServerPageLimits {
            answer: AnswerLimits {
                max_record_bytes: limits.guest.max_output_bytes,
                max_outputs: limits.max_answer_outputs,
            },
            max_requests_per_call: limits.guest.max_requests_per_call,
            answer_time: limits.server_answer_time,
        };
        let module = remote_module(Rc::new(ContextLink(ctx.clone())), start, limits);
        Ok(GuestPage::compiled(ctx, module, info))
    }

    /// Sets the embedder's timer: answers of pages driven by their server are bounded by
    /// [`crate::RuntimeLimits::server_answer_time`] with it, from the next request on, and what a
    /// server says with the status of a page that is not there is waited for a second.
    pub fn set_timer(&self, timer: Timer) {
        *self.shared.timer.borrow_mut() = Some(timer);
    }

    /// The leaves of pages driven by their server that went while their server still had
    /// them, for the embedder to send (best effort; at most [`MAX_DEPARTURES`] wait).
    pub fn take_departures(&self) -> Vec<LocalFuture<()>> {
        std::mem::take(&mut *self.shared.departures.borrow_mut())
    }
}

/// A page's exchange with its server, carried by the page's context: its runtime's fetcher and
/// timer, its transfer log, and the runtime's queue of leaves.
struct ContextLink(Rc<TabContext>);

impl ContextLink {
    /// `request` as the runtime's fetcher takes it.
    fn request(&self, request: ServerRequest) -> Request {
        let mut headers = request.headers;
        headers.push(("origin".into(), self.0.origin.clone()));
        Request {
            method: Method::Post,
            url: format!("{}{}", self.0.origin, request.path),
            headers,
            body: request.body,
            credentials: Credentials::Include(SiteContext::SameSite),
            // A retry is the page's own, with the same number: never repeated by the fetcher.
            idempotent: false,
        }
    }
}

impl ServerLink for ContextLink {
    fn send(&self, request: ServerRequest) -> LocalFuture<Result<ServerAnswer, String>> {
        let request = self.request(request);
        let stats = self.0.stats.clone();
        stats.add_request(&request.url);
        let answer = self.0.shared.fetcher.fetch(request);
        Box::pin(async move {
            let response = answer.await.map_err(|e| e.to_string())?;
            stats.add_answer(&response);
            Ok(ServerAnswer {
                status: response.status,
                content_type: response.header("content-type").map(str::to_owned),
                body: Box::new(Counted {
                    body: response.body,
                    stats,
                }),
            })
        })
    }

    fn after(&self, time: Duration) -> Option<LocalFuture<()>> {
        self.0.shared.timer.borrow().as_ref().map(|t| t(time))
    }

    fn leave(&self, request: ServerRequest) {
        let request = self.request(request);
        let fetcher = self.0.shared.fetcher.clone();
        let stats = self.0.stats.clone();
        let leave = Box::pin(async move {
            stats.add_request(&request.url);
            if let Ok(response) = fetcher.fetch(request).await {
                stats.add_answer(&response);
            }
        });
        let mut queue = self.0.shared.departures.borrow_mut();
        if queue.len() >= MAX_DEPARTURES {
            drop(queue.remove(0));
        }
        queue.push(leave);
    }

    fn exchanged(&self, up: usize, down: usize) {
        self.0.stats.add_exchange(up, down);
    }
}

/// An answer's body, its bytes counted as they come.
struct Counted {
    body: Body,
    stats: TransferStats,
}

impl AnswerBody for Counted {
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Vec<u8>, String>>> {
        self.body.as_mut().poll_next(cx).map(|chunk| {
            chunk.map(|chunk| match chunk {
                Ok(bytes) => {
                    self.stats.add_body_bytes(bytes.len());
                    Ok(bytes)
                }
                Err(e) => Err(e.to_string()),
            })
        })
    }
}
