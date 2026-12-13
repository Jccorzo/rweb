//! What the browser tells the runtime: elevated capabilities are asked of the user, and the
//! clipboard and the file picker are the window's.
//!
//! The runtime calls its embedder from inside page code (a click handler, a task being polled),
//! where the window cannot be reached without re-entering it. So [`BrowserEmbedder`] never
//! touches the window: it queues a [`ServiceRequest`] and fires a [`Signal`], and the window
//! answers the queue the next time its own task runs ([`BrowserEmbedder::take_requests`]). A
//! clipboard read or a file pick resolves when the window answers; a clipboard write is
//! queued and reported done (the window writes it on its next turn). Prompt changes fire the
//! same signal, so the window redraws its prompt card.
//!
//! The answers come back through tokio one-shot channels, which wake whichever executor polls
//! them. If the window is gone, a pending read or pick resolves as an error.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::Future;
use std::rc::Rc;
use std::task::{Poll, Waker};

use rweb_runtime::caps::{Ask, Embedder, Policy};
use rweb_runtime::transport::LocalFuture;
use tokio::sync::oneshot;

/// The most service requests waiting for the window; past it, new ones are refused.
pub const MAX_PENDING_REQUESTS: usize = 64;

/// A wake-up for the window's service task: fired by the embedder, awaited by the window.
#[derive(Clone, Default)]
pub struct Signal(Rc<SignalState>);

#[derive(Default)]
struct SignalState {
    fired: Cell<bool>,
    waker: RefCell<Option<Waker>>,
}

impl std::fmt::Debug for Signal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Signal")
            .field("fired", &self.0.fired.get())
            .finish()
    }
}

impl Signal {
    /// Fires: the waiting [`Signal::fired`] future resolves (now, or at its next poll).
    pub fn fire(&self) {
        self.0.fired.set(true);
        if let Some(w) = self.0.waker.borrow_mut().take() {
            w.wake();
        }
    }

    /// Resolves once the signal fired since the last time this resolved.
    pub fn fired(&self) -> impl Future<Output = ()> + use<> {
        let s = self.0.clone();
        std::future::poll_fn(move |cx| {
            if s.fired.replace(false) {
                Poll::Ready(())
            } else {
                *s.waker.borrow_mut() = Some(cx.waker().clone());
                Poll::Pending
            }
        })
    }

    /// Whether it fired and nobody took it yet.
    pub fn is_fired(&self) -> bool {
        self.0.fired.get()
    }
}

/// Something page code asked of the window through a capability.
#[derive(Debug)]
pub enum ServiceRequest {
    /// Read the clipboard's text.
    ClipboardRead(oneshot::Sender<Result<String, String>>),
    /// Put this text on the clipboard.
    ClipboardWrite(String),
    /// Let the user pick a file; its name and text, or `None` when they cancel.
    PickFile(oneshot::Sender<Result<Option<(String, String)>, String>>),
    /// Open this address in the system browser, outside rweb (the fallback policy sends it
    /// there; the tab stays where it was). An `https` URL, or `http` to loopback.
    OpenExternally(String),
}

/// The browser's [`Embedder`]. See the module documentation.
#[derive(Debug, Default)]
pub struct BrowserEmbedder {
    requests: RefCell<VecDeque<ServiceRequest>>,
    signal: Signal,
    prompt_changes: Cell<u64>,
}

impl BrowserEmbedder {
    /// A new embedder.
    pub fn new() -> Self {
        Self::default()
    }

    /// What the window waits on: fired when a request is queued or the prompts changed.
    pub fn signal(&self) -> Signal {
        self.signal.clone()
    }

    /// The requests queued since the last call, oldest first.
    pub fn take_requests(&self) -> Vec<ServiceRequest> {
        self.requests.borrow_mut().drain(..).collect()
    }

    /// How many times the prompts changed.
    pub fn prompt_changes(&self) -> u64 {
        self.prompt_changes.get()
    }

    /// Queues `url` for the window to open in the system browser.
    pub fn open_externally(&self, url: &str) -> Result<(), String> {
        self.queue(ServiceRequest::OpenExternally(url.to_owned()))
    }

    /// Fires the signal: something else the window serves on its next turn is waiting (what a
    /// web surface sent).
    pub fn wake(&self) {
        self.signal.fire();
    }

    fn queue(&self, request: ServiceRequest) -> Result<(), String> {
        let mut q = self.requests.borrow_mut();
        if q.len() >= MAX_PENDING_REQUESTS {
            return Err("too many requests are waiting for the browser".into());
        }
        q.push_back(request);
        drop(q);
        self.signal.fire();
        Ok(())
    }
}

fn answer<T: 'static>(
    rx: Result<oneshot::Receiver<Result<T, String>>, String>,
) -> LocalFuture<Result<T, String>> {
    Box::pin(async move {
        rx?.await
            .unwrap_or_else(|_| Err("the browser window closed".into()))
    })
}

impl Embedder for BrowserEmbedder {
    fn elevated_policy(&self, _origin: &str, _ask: &Ask) -> Policy {
        Policy::Ask
    }

    fn prompts_changed(&self) {
        self.prompt_changes.set(self.prompt_changes.get() + 1);
        self.signal.fire();
    }

    fn clipboard_read(&self) -> LocalFuture<Result<String, String>> {
        let (tx, rx) = oneshot::channel();
        answer(self.queue(ServiceRequest::ClipboardRead(tx)).map(|()| rx))
    }

    fn clipboard_write(&self, text: &str) -> Result<(), String> {
        self.queue(ServiceRequest::ClipboardWrite(text.to_owned()))
    }

    fn pick_file(&self) -> LocalFuture<Result<Option<(String, String)>, String>> {
        let (tx, rx) = oneshot::channel();
        answer(self.queue(ServiceRequest::PickFile(tx)).map(|()| rx))
    }
}

/// Polls `f` once with a no-op waker (for the model's tests).
#[cfg(test)]
pub(crate) fn poll_once<F: Future + Unpin>(f: &mut F) -> Option<F::Output> {
    let mut cx = std::task::Context::from_waker(Waker::noop());
    match std::pin::Pin::new(f).poll(&mut cx) {
        Poll::Ready(v) => Some(v),
        Poll::Pending => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rweb_protocol::Capability;

    #[test]
    fn requests_wait_for_the_window_and_the_signal_fires() {
        let e = BrowserEmbedder::new();
        let signal = e.signal();
        let mut fired = Box::pin(signal.fired());
        assert!(poll_once(&mut fired).is_none());
        assert_eq!(
            e.elevated_policy(
                "https://a.test",
                &Ask {
                    cap: Capability::ClipboardRead,
                    target: None
                }
            ),
            Policy::Ask
        );

        let mut read = e.clipboard_read();
        assert!(poll_once(&mut read).is_none(), "waits for the window");
        assert!(poll_once(&mut fired).is_some(), "the window was woken");
        e.clipboard_write("hello").unwrap();
        let mut pick = e.pick_file();
        e.open_externally("https://docs.example/").unwrap();
        let reqs = e.take_requests();
        assert_eq!(reqs.len(), 4);
        assert!(e.take_requests().is_empty());
        for r in reqs {
            match r {
                ServiceRequest::ClipboardRead(tx) => tx.send(Ok("text".into())).unwrap(),
                ServiceRequest::ClipboardWrite(t) => assert_eq!(t, "hello"),
                ServiceRequest::PickFile(tx) => drop(tx),
                ServiceRequest::OpenExternally(url) => assert_eq!(url, "https://docs.example/"),
            }
        }
        assert_eq!(poll_once(&mut read), Some(Ok("text".into())));
        assert_eq!(
            poll_once(&mut pick),
            Some(Err("the browser window closed".into()))
        );

        e.prompts_changed();
        assert!(signal.is_fired());
        assert_eq!(e.prompt_changes(), 1);
    }

    #[test]
    fn a_flood_of_requests_is_bounded() {
        let e = BrowserEmbedder::new();
        for _ in 0..MAX_PENDING_REQUESTS {
            e.clipboard_write("x").unwrap();
        }
        assert!(e.clipboard_write("x").is_err());
        let mut read = e.clipboard_read();
        assert!(poll_once(&mut read).unwrap().is_err());
        assert_eq!(e.take_requests().len(), MAX_PENDING_REQUESTS);
    }
}
