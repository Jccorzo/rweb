//! A [`Fetcher`] over the browser's `fetch` (feature `web`, `wasm32` only).
//!
//! Each request is one `fetch` call with the method, headers and body of the runtime's
//! [`Request`]. The future resolves as soon as the browser has the status and headers; the body
//! is then read through the response's `ReadableStream` reader, one chunk per `read()`, so a
//! frame stream's code frame is decoded and compiled while its props are still on the wire.
//!
//! Every JavaScript failure is a [`FetchError`] carrying the exception's message: a rejected
//! promise (no network, a CORS refusal, an aborted stream), a constructor that throws (a bad
//! URL or header value), a value of an unexpected type. Nothing here panics or unwraps.
//! Dropping a body before its end cancels the reader, so a navigation that was overtaken stops
//! downloading.
//!
//! Requests carry the browser's defaults for credentials (`same-origin`) and caching; the
//! runtime only ever asks its own origin.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use futures_core::Stream;
use js_sys::{Array, Reflect, Uint8Array};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use crate::transport::{Body, FetchError, Fetcher, LocalFuture, Method, Request, Response};

/// At most this many response headers are kept (the rest are ignored).
const MAX_HEADERS: usize = 256;

/// The browser's `fetch` as the runtime's [`Fetcher`]. See the module documentation.
#[derive(Clone, Debug, Default)]
pub struct WebFetcher;

impl WebFetcher {
    /// A fetcher over the global `fetch` (a window's or a worker's).
    pub fn new() -> Self {
        Self
    }
}

impl Fetcher for WebFetcher {
    fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
        Box::pin(async move {
            let promise = start(&request)?;
            let value = JsFuture::from(promise)
                .await
                .map_err(|e| js_error(&format!("{} failed", request.url), &e))?;
            let response: web_sys::Response = value.dyn_into().map_err(|_| {
                FetchError(format!("{}: `fetch` did not give a response", request.url))
            })?;
            let headers = headers(&response.headers());
            let body: Body = match response.body() {
                Some(stream) => {
                    let reader = web_sys::ReadableStreamDefaultReader::new(&stream)
                        .map_err(|e| js_error("the response body cannot be read", &e))?;
                    Box::pin(ReaderBody {
                        reader: Some(reader),
                        pending: None,
                    })
                }
                None => Box::pin(ReaderBody {
                    reader: None,
                    pending: None,
                }),
            };
            // The browser follows redirects itself; `url` is where they ended (empty for a
            // response it did not get from the network).
            let url = response.url();
            Ok(Response {
                reused: None,
                url: if url.is_empty() {
                    request.url.clone()
                } else {
                    url
                },
                status: response.status(),
                headers,
                body,
            })
        })
    }
}

/// Builds the browser request and calls the global `fetch` with it.
fn start(request: &Request) -> Result<js_sys::Promise, FetchError> {
    let init = web_sys::RequestInit::new();
    init.set_method(match request.method {
        Method::Get => "GET",
        Method::Post => "POST",
    });
    let headers =
        web_sys::Headers::new().map_err(|e| js_error("the request headers cannot be made", &e))?;
    for (name, value) in &request.headers {
        headers
            .append(name, value)
            .map_err(|e| js_error(&format!("request header `{name}`"), &e))?;
    }
    init.set_headers(&headers);
    if !request.body.is_empty() {
        init.set_body(&Uint8Array::from(&request.body[..]));
    }
    let browser_request = web_sys::Request::new_with_str_and_init(&request.url, &init)
        .map_err(|e| js_error(&format!("`{}` cannot be requested", request.url), &e))?;
    let global = js_sys::global();
    if let Some(window) = global.dyn_ref::<web_sys::Window>() {
        Ok(window.fetch_with_request(&browser_request))
    } else if let Some(worker) = global.dyn_ref::<web_sys::WorkerGlobalScope>() {
        Ok(worker.fetch_with_request(&browser_request))
    } else {
        Err(FetchError(
            "this JavaScript context has no `fetch` (not a window or a worker)".into(),
        ))
    }
}

/// The response headers as name and value pairs (names are lowercase in the Fetch API).
fn headers(headers: &web_sys::Headers) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for entry in headers.entries() {
        if out.len() >= MAX_HEADERS {
            break;
        }
        let Ok(entry) = entry else { break };
        let pair = Array::from(&entry);
        if let (Some(name), Some(value)) = (pair.get(0).as_string(), pair.get(1).as_string()) {
            out.push((name, value));
        }
    }
    out
}

/// A JavaScript exception as a fetch error: `what` and the exception's name and message.
fn js_error(what: &str, e: &JsValue) -> FetchError {
    FetchError(format!("{what}: {}", js_message(e)))
}

/// The message of a thrown or rejected value.
fn js_message(e: &JsValue) -> String {
    if let Some(error) = e.dyn_ref::<js_sys::Error>() {
        let name = String::from(error.name());
        let message = String::from(error.message());
        if name.is_empty() {
            message
        } else {
            format!("{name}: {message}")
        }
    } else if let Some(s) = e.as_string() {
        s
    } else {
        "a JavaScript exception without a message".into()
    }
}

/// A response body read through a `ReadableStreamDefaultReader`: one `read()` in flight at a
/// time; `reader` is `None` once the body ended or failed.
struct ReaderBody {
    reader: Option<web_sys::ReadableStreamDefaultReader>,
    pending: Option<JsFuture>,
}

impl Stream for ReaderBody {
    type Item = Result<Vec<u8>, FetchError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        loop {
            let Some(reader) = &this.reader else {
                return Poll::Ready(None);
            };
            let read = this
                .pending
                .get_or_insert_with(|| JsFuture::from(reader.read()));
            let result = match Pin::new(read).poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(r) => r,
            };
            this.pending = None;
            let chunk = result
                .map_err(|e| js_error("the response body failed", &e))
                .and_then(|r| read_result(&r));
            match chunk {
                Ok(Some(bytes)) if bytes.is_empty() => continue,
                Ok(Some(bytes)) => return Poll::Ready(Some(Ok(bytes))),
                Ok(None) => {
                    this.reader = None;
                    return Poll::Ready(None);
                }
                Err(e) => {
                    if let Some(reader) = this.reader.take() {
                        let _ = reader.cancel();
                    }
                    return Poll::Ready(Some(Err(e)));
                }
            }
        }
    }
}

/// One `read()` result: `Some(bytes)`, or `None` at the end of the body.
fn read_result(result: &JsValue) -> Result<Option<Vec<u8>>, FetchError> {
    let done = Reflect::get(result, &JsValue::from_str("done"))
        .map_err(|e| js_error("a body read result", &e))?;
    if done.is_truthy() {
        return Ok(None);
    }
    let value = Reflect::get(result, &JsValue::from_str("value"))
        .map_err(|e| js_error("a body read result", &e))?;
    let bytes: Uint8Array = value
        .dyn_into()
        .map_err(|_| FetchError("a response body chunk is not bytes".into()))?;
    Ok(Some(bytes.to_vec()))
}

impl Drop for ReaderBody {
    fn drop(&mut self) {
        // Not read to its end: stop the download (the returned promise is not awaited).
        if let Some(reader) = self.reader.take() {
            let _ = reader.cancel();
        }
    }
}
