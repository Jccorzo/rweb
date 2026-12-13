//! A [`Fetcher`] over hyper and tokio, for native embedders, tools and tests (feature
//! `native`; not for wasm32).
//!
//! Plain HTTP/1.1 over TCP, one connection per request: enough for a development server and
//! loopback tests. A browser shell with TLS, connection reuse and HTTP/2 brings its own
//! fetcher. The futures need a tokio runtime (current-thread is enough); the connection is
//! driven on it with `tokio::spawn`.

use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use futures_core::Stream;
use http_body_util::Full;
use hyper::body::{Body as _, Incoming};

use crate::transport::{Body, FetchError, Fetcher, LocalFuture, Method, Request, Response};

/// The native fetcher. See the module documentation.
#[derive(Clone, Copy, Debug, Default)]
pub struct NativeFetcher;

impl Fetcher for NativeFetcher {
    fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
        Box::pin(fetch(request))
    }
}

fn split_url(url: &str) -> Result<(String, String), FetchError> {
    let rest = url.strip_prefix("http://").ok_or_else(|| {
        FetchError(format!(
            "`{url}`: the native fetcher speaks plain http only"
        ))
    })?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let authority = if authority.contains(':') {
        authority.to_owned()
    } else {
        format!("{authority}:80")
    };
    Ok((authority, path.to_owned()))
}

async fn fetch(request: Request) -> Result<Response, FetchError> {
    let err = |e: &dyn std::fmt::Display| FetchError(e.to_string());
    let (authority, path) = split_url(&request.url)?;
    let stream = tokio::net::TcpStream::connect(&authority)
        .await
        .map_err(|e| err(&e))?;
    let io = hyper_util::rt::TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
        .await
        .map_err(|e| err(&e))?;
    tokio::spawn(async move {
        // The connection ends with its request; an error here surfaces on the body.
        let _ = conn.await;
    });
    let mut builder = hyper::Request::builder()
        .method(match request.method {
            Method::Get => hyper::Method::GET,
            Method::Post => hyper::Method::POST,
        })
        .uri(path)
        .header("host", authority);
    for (name, value) in &request.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let req = builder
        .body(Full::new(Bytes::from(request.body)))
        .map_err(|e| err(&e))?;
    let response = sender.send_request(req).await.map_err(|e| err(&e))?;
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .filter_map(|(n, v)| Some((n.as_str().to_owned(), v.to_str().ok()?.to_owned())))
        .collect();
    let body: Body = Box::pin(IncomingStream(response.into_body()));
    Ok(Response {
        status,
        headers,
        body,
    })
}

struct IncomingStream(Incoming);

impl Stream for IncomingStream {
    type Item = Result<Vec<u8>, FetchError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            match Pin::new(&mut self.0).poll_frame(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Ready(Some(Err(e))) => {
                    return Poll::Ready(Some(Err(FetchError(e.to_string()))));
                }
                Poll::Ready(Some(Ok(frame))) => {
                    if let Ok(data) = frame.into_data() {
                        return Poll::Ready(Some(Ok(data.to_vec())));
                    }
                    // Trailers: not part of the body.
                }
            }
        }
    }
}
