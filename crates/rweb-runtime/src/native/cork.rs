//! Holds back what HTTP/2 says first on a connection opened ahead of a request.
//!
//! An HTTP/2 client starts with a preface and its settings, without waiting to be asked. On a
//! connection opened ahead that would be more than a handshake, so [`Corked`] takes those
//! writes and keeps them until a request takes the connection ([`Cork::pull`]); they then go
//! out in front of it, at no cost in round trips. What the server sends is read all along, so a
//! connection it closes is noticed while it waits. One that no request takes ends with nothing
//! of HTTP having been sent on it.

use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Waker, ready};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// The most held back, in bytes: HTTP/2's preface and settings are far below it. A server that
/// provokes more (pings to answer) waits for a request to come.
const MAX_HELD_BYTES: usize = 16 * 1024;

/// What keeps a [`Corked`] connection from writing, until it is pulled, once.
#[derive(Debug, Default)]
pub(super) struct Cork(Mutex<State>);

#[derive(Debug, Default)]
enum State {
    /// Writes are held.
    #[default]
    In,
    /// Writes are held, as many as there is room for: this writer waits.
    Waiting(Waker),
    /// Writes go out.
    Out,
}

impl Cork {
    /// Lets the connection write from now on: a request has taken it.
    pub(super) fn pull(&self) {
        let before = std::mem::replace(&mut *self.lock(), State::Out);
        if let State::Waiting(writer) = before {
            writer.wake();
        }
    }

    fn is_out(&self) -> bool {
        matches!(*self.lock(), State::Out)
    }

    /// Ready once it is out.
    fn poll_out(&self, cx: &mut Context<'_>) -> Poll<()> {
        let mut state = self.lock();
        if matches!(*state, State::Out) {
            return Poll::Ready(());
        }
        *state = State::Waiting(cx.waker().clone());
        Poll::Pending
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// An IO under a [`Cork`] (none: it writes as it is asked to).
pub(super) struct Corked<T> {
    io: T,
    /// Written while the cork was in, and not sent yet.
    held: Vec<u8>,
    cork: Option<Arc<Cork>>,
}

impl<T: AsyncWrite + Unpin> Corked<T> {
    pub(super) fn new(io: T, cork: Option<Arc<Cork>>) -> Self {
        Self {
            io,
            held: Vec::new(),
            cork,
        }
    }

    /// Whether writes are still held.
    fn corked(&mut self) -> bool {
        if self.cork.as_ref().is_some_and(|c| c.is_out()) {
            self.cork = None;
        }
        self.cork.is_some()
    }

    /// Sends what was held, once the cork is out.
    fn poll_send_held(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while !self.held.is_empty() {
            let n = ready!(Pin::new(&mut self.io).poll_write(cx, &self.held))?;
            if n == 0 {
                return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
            }
            self.held.drain(..n);
        }
        Poll::Ready(Ok(()))
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for Corked<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Corked<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.corked() {
            let room = MAX_HELD_BYTES.saturating_sub(self.held.len());
            if room > 0 {
                let n = buf.len().min(room);
                self.held.extend_from_slice(&buf[..n]);
                return Poll::Ready(Ok(n));
            }
            if let Some(cork) = &self.cork {
                ready!(cork.poll_out(cx));
            }
            self.cork = None;
        }
        ready!(self.poll_send_held(cx))?;
        Pin::new(&mut self.io).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        if self.cork.is_none() && self.held.is_empty() {
            return Pin::new(&mut self.io).poll_write_vectored(cx, bufs);
        }
        let first = bufs.iter().find(|b| !b.is_empty()).map_or(&[][..], |b| b);
        self.poll_write(cx, first)
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.corked() {
            return Poll::Ready(Ok(()));
        }
        ready!(self.poll_send_held(cx))?;
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.corked() {
            // No request came: what was held is never sent.
            self.held.clear();
        } else {
            ready!(self.poll_send_held(cx))?;
        }
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}
