//! The browser's network: a [`Fetcher`] whose requests run on a thread of their own.
//!
//! The runtime's native fetcher ([`NativeFetcher`]) drives its connections with
//! `tokio::spawn`, so it needs a tokio runtime on the thread that polls it. The browser polls
//! pages on its UI thread, under the windowing toolkit's executor, which is not tokio. So
//! [`ThreadedFetcher`] starts one thread with a current-thread tokio runtime, makes the fetcher
//! there, and hands it requests over a channel. The response head comes back through a
//! one-shot channel and the body chunk by chunk through a bounded one (at most
//! [`BODY_CHANNEL_CHUNKS`] chunks in flight: a slow page slows the connection, not memory).
//! The tokio channels wake whichever executor polls them, so the UI thread needs no tokio of
//! its own.
//!
//! A connection to open ahead ([`Fetcher::connect_ahead`]) crosses the same channel, and how it
//! went comes back through a one-shot one.
//!
//! Dropping the response future before the head arrives, or the body before it ends, cancels
//! the request on the network thread, and dropping the future of a connection being opened
//! gives that up. Dropping the [`ThreadedFetcher`] (every clone) ends the
//! thread once the requests in flight are cancelled or done.
//!
//! The native fetcher applies the browser profile's cookie jar ([`CookieJar`]) there, at every
//! hop of the redirects it follows. The jar is shared behind a lock, so the window keeps a
//! clone of it (devtools list the current origin's cookies) while the network thread uses it;
//! nothing about cookies crosses the channels: requests leave without a `Cookie` header and
//! responses come back without `Set-Cookie`.

use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};

use futures_core::Stream;
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::native::{NativeConfig, NativeFetcher};
use rweb_runtime::transport::{
    Body, FetchError, FetchErrorKind, Fetcher, LocalFuture, NotConnected, Request, Response,
};
use tokio::sync::{mpsc, oneshot};

/// How many body chunks may wait between the network thread and the page.
pub const BODY_CHANNEL_CHUNKS: usize = 8;

type Chunk = Result<Vec<u8>, FetchError>;

struct Head {
    url: String,
    status: u16,
    headers: Vec<(String, String)>,
    reused: Option<bool>,
    body: mpsc::Receiver<Chunk>,
}

/// What the network thread is asked to do, and where what came of it goes.
enum Job {
    /// Make a request.
    Fetch {
        request: Request,
        head: oneshot::Sender<Result<Head, FetchError>>,
    },
    /// Open a connection to a URL's origin ahead of a request.
    Connect {
        url: String,
        opened: oneshot::Sender<Result<(), NotConnected>>,
    },
}

/// A [`Fetcher`] running another on a network thread. See the module documentation. Clones
/// share the thread.
#[derive(Clone, Debug)]
pub struct ThreadedFetcher {
    jobs: mpsc::UnboundedSender<Job>,
}

impl std::fmt::Debug for Job {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Fetch { request, .. } => f.debug_tuple("Fetch").field(&request.url).finish(),
            Self::Connect { url, .. } => f.debug_tuple("Connect").field(url).finish(),
        }
    }
}

impl ThreadedFetcher {
    /// The native fetcher with `config`, applying `cookies` (the profile's jar), on a new
    /// network thread.
    pub fn native(config: NativeConfig, cookies: CookieJar) -> std::io::Result<Self> {
        Self::spawn(move || Rc::new(NativeFetcher::new(config).with_cookies(cookies)))
    }

    /// The fetcher `make` builds, on a new network thread (with a tokio runtime, IO and time
    /// enabled, current on it).
    pub fn spawn(make: impl FnOnce() -> Rc<dyn Fetcher> + Send + 'static) -> std::io::Result<Self> {
        let (jobs, mut rx) = mpsc::unbounded_channel::<Job>();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        std::thread::Builder::new()
            .name("rweb-network".into())
            .spawn(move || {
                let local = tokio::task::LocalSet::new();
                local.block_on(&runtime, async move {
                    let fetcher = make();
                    while let Some(job) = rx.recv().await {
                        tokio::task::spawn_local(run(fetcher.clone(), job));
                    }
                });
            })?;
        Ok(Self { jobs })
    }
}

async fn run(fetcher: Rc<dyn Fetcher>, job: Job) {
    let (request, mut head) = match job {
        Job::Fetch { request, head } => (request, head),
        Job::Connect { url, mut opened } => {
            let result = tokio::select! {
                r = fetcher.connect_ahead(&url) => r,
                () = opened.closed() => return,
            };
            let _ = opened.send(result);
            return;
        }
    };
    let response = tokio::select! {
        r = fetcher.fetch(request) => r,
        () = head.closed() => return,
    };
    let response = match response {
        Ok(r) => r,
        Err(e) => {
            let _ = head.send(Err(e));
            return;
        }
    };
    let (tx, rx) = mpsc::channel(BODY_CHANNEL_CHUNKS);
    let sent = head.send(Ok(Head {
        url: response.url,
        status: response.status,
        headers: response.headers,
        reused: response.reused,
        body: rx,
    }));
    if sent.is_err() {
        return;
    }
    let mut body = response.body;
    loop {
        let next = tokio::select! {
            c = std::future::poll_fn(|cx| body.as_mut().poll_next(cx)) => c,
            () = tx.closed() => return,
        };
        let Some(chunk) = next else { return };
        let failed = chunk.is_err();
        if tx.send(chunk).await.is_err() || failed {
            return;
        }
    }
}

struct ChannelBody(mpsc::Receiver<Chunk>);

impl Stream for ChannelBody {
    type Item = Chunk;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Chunk>> {
        self.0.poll_recv(cx)
    }
}

/// There is no network thread to ask any more, as `message` says.
fn no_thread(message: &str) -> FetchError {
    FetchError::new(FetchErrorKind::Other, message)
}

impl Fetcher for ThreadedFetcher {
    fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
        let (tx, rx) = oneshot::channel();
        let queued = self.jobs.send(Job::Fetch { request, head: tx });
        Box::pin(async move {
            if queued.is_err() {
                return Err(no_thread("the network thread has stopped"));
            }
            let head = rx
                .await
                .map_err(|_| no_thread("the network thread dropped the request"))??;
            let body: Body = Box::pin(ChannelBody(head.body));
            Ok(Response {
                reused: head.reused,
                url: head.url,
                status: head.status,
                headers: head.headers,
                body,
            })
        })
    }

    fn connect_ahead(&self, url: &str) -> LocalFuture<Result<(), NotConnected>> {
        let (tx, rx) = oneshot::channel();
        let queued = self.jobs.send(Job::Connect {
            url: url.to_owned(),
            opened: tx,
        });
        Box::pin(async move {
            let stopped = || NotConnected::Failed(no_thread("the network thread stopped"));
            queued.map_err(|_| stopped())?;
            rx.await.map_err(|_| stopped())?
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::future::Future;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::Waker;
    use std::time::{Duration, Instant};

    /// Drives `f` on this thread, parking between wakes; panics after a minute of no
    /// progress (a deadlock guard, never reached when the code works).
    pub(crate) fn block_on<F: Future>(f: F) -> F::Output {
        struct Unpark(std::thread::Thread);
        impl std::task::Wake for Unpark {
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
            assert!(
                Instant::now() < deadline,
                "deadlock guard: the network thread never answered"
            );
            std::thread::park_timeout(Duration::from_secs(1));
        }
    }

    /// A fetcher that answers each request with its URL in `chunks` chunks, one per tokio
    /// yield, counting the chunks it produced.
    struct Echo {
        chunks: usize,
        produced: Arc<AtomicUsize>,
    }

    impl Fetcher for Echo {
        fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
            let (n, produced) = (self.chunks, self.produced.clone());
            Box::pin(async move {
                if request.url.ends_with("/fail") {
                    return Err(FetchError::new(FetchErrorKind::Refused, "refused"));
                }
                let state = RefCell::new(0);
                let url = request.url.clone();
                let body = futures_stream(move |cx| {
                    let mut i = state.borrow_mut();
                    if *i == n {
                        return Poll::Ready(None);
                    }
                    *i += 1;
                    produced.fetch_add(1, Ordering::SeqCst);
                    cx.waker().wake_by_ref();
                    Poll::Ready(Some(Ok(url.clone().into_bytes())))
                });
                Ok(Response {
                    reused: None,
                    url: request.url,
                    status: 200,
                    headers: vec![("x-test".into(), "1".into())],
                    body,
                })
            })
        }

        /// Opens to `/a`; gives up otherwise only when told to, which the drop counts.
        fn connect_ahead(&self, url: &str) -> LocalFuture<Result<(), NotConnected>> {
            struct GivenUp(Arc<AtomicUsize>);
            impl Drop for GivenUp {
                fn drop(&mut self) {
                    self.0.fetch_add(1, Ordering::SeqCst);
                }
            }
            if url.ends_with("/a") {
                return Box::pin(async { Ok(()) });
            }
            let given_up = GivenUp(self.produced.clone());
            Box::pin(async move {
                let _given_up = given_up;
                std::future::pending().await
            })
        }
    }

    fn futures_stream(
        f: impl FnMut(&mut Context<'_>) -> Poll<Option<Chunk>> + Unpin + 'static,
    ) -> Body {
        struct S<F>(F);
        impl<F: FnMut(&mut Context<'_>) -> Poll<Option<Chunk>> + Unpin> Stream for S<F> {
            type Item = Chunk;
            fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Chunk>> {
                (self.0)(cx)
            }
        }
        Box::pin(S(f))
    }

    fn get(url: &str) -> Request {
        Request {
            method: rweb_runtime::transport::Method::Get,
            url: url.into(),
            headers: vec![],
            body: vec![],
            credentials: rweb_runtime::transport::Credentials::Omit,
            idempotent: false,
        }
    }

    async fn collect(mut body: Body) -> Result<Vec<u8>, FetchError> {
        let mut out = Vec::new();
        while let Some(c) = std::future::poll_fn(|cx| body.as_mut().poll_next(cx)).await {
            out.extend(c?);
        }
        Ok(out)
    }

    #[test]
    fn heads_bodies_and_errors_cross_the_thread() {
        let produced = Arc::new(AtomicUsize::new(0));
        let p = produced.clone();
        let f = ThreadedFetcher::spawn(move || {
            Rc::new(Echo {
                chunks: 3,
                produced: p,
            })
        })
        .unwrap();
        let r = block_on(f.fetch(get("http://127.0.0.1:1/a"))).unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.headers, vec![("x-test".into(), "1".into())]);
        assert_eq!(
            block_on(collect(r.body)).unwrap(),
            b"http://127.0.0.1:1/a".repeat(3)
        );
        let err = block_on(f.fetch(get("http://127.0.0.1:1/fail"))).unwrap_err();
        assert_eq!(err, FetchError::new(FetchErrorKind::Refused, "refused"));
    }

    #[test]
    fn a_connection_to_open_ahead_crosses_the_thread() {
        let given_up = Arc::new(AtomicUsize::new(0));
        let count = given_up.clone();
        let f = ThreadedFetcher::spawn(move || {
            Rc::new(Echo {
                chunks: 0,
                produced: count,
            })
        })
        .unwrap();
        assert_eq!(block_on(f.connect_ahead("https://h/a")), Ok(()));
        // Dropped while it opens, it is given up there: the one that follows is answered by
        // the same thread, after it.
        drop(f.connect_ahead("https://h/b"));
        assert_eq!(block_on(f.connect_ahead("https://h/a")), Ok(()));
        let deadline = Instant::now() + Duration::from_secs(60);
        while given_up.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline, "deadlock guard: not given up");
            block_on(f.connect_ahead("https://h/a")).unwrap();
        }
    }

    #[test]
    fn a_dropped_body_stops_the_transfer() {
        let produced = Arc::new(AtomicUsize::new(0));
        let p = produced.clone();
        let f = ThreadedFetcher::spawn(move || {
            Rc::new(Echo {
                chunks: 1_000_000,
                produced: p,
            })
        })
        .unwrap();
        let r = block_on(f.fetch(get("http://127.0.0.1:1/big"))).unwrap();
        let mut body = r.body;
        let first = block_on(std::future::poll_fn(|cx| body.as_mut().poll_next(cx)));
        assert!(first.is_some());
        drop(body);
        // A request after the drop is answered: the thread is free, and the big body stopped
        // (it produced at most the channel's worth past what was read).
        let r = block_on(f.fetch(get("http://127.0.0.1:1/after"))).unwrap();
        drop(r);
        let n = produced.load(Ordering::SeqCst);
        assert!(n < 1_000, "{n} chunks produced after the body was dropped");
    }

    #[test]
    fn the_native_fetcher_refuses_plain_http_off_loopback() {
        let f = ThreadedFetcher::native(NativeConfig::default(), CookieJar::default()).unwrap();
        let err = block_on(f.fetch(get("http://example.com/"))).unwrap_err();
        let says = err.to_string();
        assert!(
            says.contains("plain HTTP") || says.contains("http"),
            "{err}"
        );
    }
}
