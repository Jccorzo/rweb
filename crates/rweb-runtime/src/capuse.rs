//! One use of a capability, from its arguments to its value, without page code's value
//! representation: the check at the use ([`crate::caps::GrantTable::check_use`]), the wait for
//! the user's answer, the check again after it, and the work itself over the tab's fetcher,
//! store, navigation queue and embedder.
//!
//! Interpreted pages reach it through their capability values' methods ([`crate::bridge`]);
//! guest pages through their requests ([`crate::guest`]). Both get exactly the same checks and
//! the same work; only how the value is handed to page code differs.

use std::rc::Rc;

use rweb_protocol::Capability;
use rweb_protocol::cookie::SiteContext;

use crate::bridge::{MAX_NAVIGATION_REQUESTS, Shared, TabContext};
use crate::caps::{CapError, CapabilityHandle, Use};
use crate::nav::NavigationRequest;
use crate::transport::{Credentials, LocalFuture, Method, Request, read_body};

/// One capability method call, with its arguments read (so it can wait for a prompt).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CapOp {
    OriginGet(String),
    CrossGet(String, Result<String, String>),
    KvGet(String),
    KvSet(String, String),
    KvRemove(String),
    Go(String),
    ClipboardRead,
    ClipboardWrite(String),
    Pick,
}

/// What a capability method returns when it succeeds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CapValue {
    /// Nothing (`()`).
    Unit,
    /// Text: a body, the clipboard.
    Text(String),
    /// A value that may be absent: a store's key.
    MaybeText(Option<String>),
    /// A picked file's name and text, or nothing when the user cancelled.
    File(Option<(String, String)>),
}

/// How a use ended, for page code: the method's value (`Ok`), or the `Err(message)` the method
/// returns (a refusal the user decided, a failed request). Page code handles both.
pub(crate) type CapResult = Result<CapValue, CapFailure>;

/// Why a use gave no value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CapFailure {
    /// The request failed (the network, a status, a malformed target, the store's bound).
    Failed(String),
    /// The server answered with this status (an HTTP request that reached it).
    Status(u16),
    /// A capability check refused it (the user denied or revoked it, a prompt is pending or
    /// was dismissed, too many prompts).
    Refused(String),
}

impl CapFailure {
    /// The message an interpreted page's method returns as its `Err`.
    pub(crate) fn message(&self) -> String {
        match self {
            Self::Failed(m) | Self::Refused(m) => m.clone(),
            Self::Status(s) => format!("the server answered {s}"),
        }
    }
}

/// A use refused in a way that is not a value page code handles: a token that is not one, of
/// another kind, tab or origin, or an ordinary capability revoked. An interpreted page's run
/// fails with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RunFailure(pub(crate) String);

/// A use, once checked.
pub(crate) enum Begun {
    /// Decided at once.
    Now(Result<CapResult, RunFailure>),
    /// Waits for the network, the user's answer or the embedder.
    Later(LocalFuture<Result<CapResult, RunFailure>>),
}

impl CapOp {
    /// The other origin a cross-origin request reaches, or why its URL is refused.
    pub(crate) fn target(&self) -> Result<Option<String>, String> {
        match self {
            Self::CrossGet(_, origin) => origin.clone().map(Some),
            _ => Ok(None),
        }
    }

    /// Whether the method is asynchronous for page code (it returns a future).
    pub(crate) fn is_async(&self) -> bool {
        matches!(
            self,
            Self::OriginGet(_) | Self::CrossGet(..) | Self::ClipboardRead | Self::Pick
        )
    }

    /// The cross-origin `GET` of `url`, with the other origin it reaches (or why its URL is
    /// refused: not an URL, or plain HTTP to another machine).
    pub(crate) fn cross_get(url: String) -> Self {
        let origin = crate::nav::parse_url(&url)
            .map_err(|e| e.to_string())
            .and_then(|u| {
                if u.scheme == "http" && !u.is_loopback() {
                    Err(format!(
                        "`{url}` is plain HTTP; cross-origin requests need https (or http to this machine)"
                    ))
                } else {
                    Ok(u.origin())
                }
            });
        Self::CrossGet(url, origin)
    }

    /// Runs it now: the value of a synchronous method, or a future for an asynchronous one.
    fn run(self, tab: &Rc<TabContext>) -> Begun {
        if self.is_async() {
            let tab = tab.clone();
            return Begun::Later(Box::pin(async move { Ok(self.run_async(&tab).await) }));
        }
        Begun::Now(Ok(self.run_sync(tab)))
    }

    fn run_sync(self, tab: &Rc<TabContext>) -> CapResult {
        let shared = &tab.shared;
        match self {
            Self::KvGet(key) => {
                let kv = shared.kv.borrow();
                Ok(CapValue::MaybeText(
                    kv.get(&tab.origin)
                        .and_then(|s| s.get(&key))
                        .map(str::to_owned),
                ))
            }
            Self::KvSet(key, value) => {
                let mut kv = shared.kv.borrow_mut();
                let store = kv.entry(tab.origin.clone()).or_default();
                store
                    .set(&key, &value, shared.limits.max_kv_bytes)
                    .map(|_| CapValue::Unit)
                    .map_err(CapFailure::Failed)
            }
            Self::KvRemove(key) => {
                if let Some(s) = shared.kv.borrow_mut().get_mut(&tab.origin) {
                    s.remove(&key);
                }
                Ok(CapValue::Unit)
            }
            Self::Go(target) => {
                // Checked now (scheme, host, hostile text); resolved against the page when the
                // embedder takes it, and dropped if the page is no longer shown by then.
                if let Err(e) = crate::nav::resolve(&tab.origin, "/", &target) {
                    return Err(CapFailure::Failed(e.to_string()));
                }
                let mut q = tab.navigation_requests.borrow_mut();
                if q.len() >= MAX_NAVIGATION_REQUESTS {
                    q.remove(0);
                }
                q.push(NavigationRequest {
                    page: tab.page.get(),
                    target,
                });
                Ok(CapValue::Unit)
            }
            Self::ClipboardWrite(text) => shared
                .embedder
                .clipboard_write(&text)
                .map(|_| CapValue::Unit)
                .map_err(CapFailure::Failed),
            Self::OriginGet(_) | Self::CrossGet(..) | Self::ClipboardRead | Self::Pick => Err(
                CapFailure::Failed("an asynchronous method was run synchronously".into()),
            ),
        }
    }

    /// Runs it to its value (an asynchronous method's work; a synchronous one at once).
    async fn run_async(self, tab: &Rc<TabContext>) -> CapResult {
        let shared = tab.shared.clone();
        match self {
            Self::OriginGet(target) => {
                if !target.starts_with('/') || target.starts_with("//") {
                    return Err(CapFailure::Failed(format!(
                        "`{target}` is not a path on this page's origin"
                    )));
                }
                let url = format!("{}{target}", tab.origin);
                let credentials = Credentials::Include(SiteContext::SameSite);
                http_get(&shared, tab, url, credentials).await
            }
            // Another origin's requests carry no cookies, and its cookies are not kept.
            Self::CrossGet(url, _) => http_get(&shared, tab, url, Credentials::Omit).await,
            Self::ClipboardRead => shared
                .embedder
                .clipboard_read()
                .await
                .map(CapValue::Text)
                .map_err(CapFailure::Failed),
            Self::Pick => shared
                .embedder
                .pick_file()
                .await
                .map(CapValue::File)
                .map_err(CapFailure::Failed),
            other => other.run_sync(tab),
        }
    }
}

/// Begins `op`, a use of `handle` (of capability `cap`) by page code in `tab`: checks it at the
/// use, and either decides at once or returns the future that waits for the user's answer
/// (checking again after it, since the grant may have been revoked meanwhile) and does the
/// work.
pub(crate) fn begin(
    tab: &Rc<TabContext>,
    handle: &CapabilityHandle,
    cap: Capability,
    op: CapOp,
) -> Begun {
    // A request that is malformed (a URL that is not an allowed origin) fails as a value
    // before anything is asked.
    let target = match op.target() {
        Ok(t) => t,
        Err(e) => return Begun::Now(Ok(Err(CapFailure::Failed(e)))),
    };
    let shared = tab.shared.clone();
    let check = shared.grants_do(|g| {
        g.check_use(
            &*shared.embedder,
            handle,
            cap,
            &tab.origin,
            tab.tab,
            target.as_deref(),
        )
    });
    match check {
        Use::Allowed => op.run(tab),
        Use::Refused(e) => Begun::Now(refused(cap, e).map(Err)),
        Use::Wait { prompt, grant } => {
            if !op.is_async() {
                // `ClipboardWrite.write` returns at once: it cannot wait for the user.
                return Begun::Now(Ok(Err(CapFailure::Refused(
                    CapError::Pending(cap).to_string(),
                ))));
            }
            let handle = handle.clone();
            let tab = tab.clone();
            Begun::Later(Box::pin(async move {
                let answered = std::future::poll_fn(|cx| {
                    tab.shared
                        .grants
                        .borrow_mut()
                        .poll_answer(prompt, grant, cx)
                })
                .await;
                if let Err(e) = answered {
                    return refused(cap, e).map(Err);
                }
                // Checked again at the use: it may have been revoked meanwhile.
                let shared = tab.shared.clone();
                let again = shared.grants_do(|g| {
                    g.check_use(
                        &*shared.embedder,
                        &handle,
                        cap,
                        &tab.origin,
                        tab.tab,
                        target.as_deref(),
                    )
                });
                match again {
                    Use::Allowed => Ok(op.run_async(&tab).await),
                    Use::Refused(e) => refused(cap, e).map(Err),
                    Use::Wait { .. } => {
                        Ok(Err(CapFailure::Refused(CapError::Pending(cap).to_string())))
                    }
                }
            }))
        }
    }
}

/// How a refusal reaches page code: a token that is not one, or of another kind, tab or
/// origin, fails the run, and so does an ordinary capability revoked; a decision of the
/// user's (denied, revoked, not answered, dismissed, too many prompts) is the method's `Err`,
/// which page code handles.
fn refused(cap: Capability, e: CapError) -> Result<CapFailure, RunFailure> {
    match e {
        CapError::Revoked(_) if cap.is_elevated() => Ok(CapFailure::Refused(e.to_string())),
        CapError::Denied(_)
        | CapError::Pending(_)
        | CapError::Dismissed(_)
        | CapError::TooManyPrompts => Ok(CapFailure::Refused(e.to_string())),
        CapError::BadRequest(_) => Ok(CapFailure::Failed(e.to_string())),
        other => Err(RunFailure(other.to_string())),
    }
}

/// A `GET` for a capability: `200` only, the body as UTF-8 text within the response bound. The
/// page gets the body and nothing else: no status line, no headers, no cookies.
async fn http_get(
    shared: &Rc<Shared>,
    tab: &Rc<TabContext>,
    url: String,
    credentials: Credentials,
) -> CapResult {
    let stats = tab.stats.clone();
    let response = shared
        .fetcher
        .fetch(Request {
            method: Method::Get,
            url,
            headers: Vec::new(),
            body: Vec::new(),
            credentials,
            idempotent: false,
        })
        .await;
    match response {
        Err(e) => Err(CapFailure::Failed(e.0)),
        Ok(mut r) if r.status == 200 => {
            match read_body(
                &mut r.body,
                shared.limits.max_rpc_response_bytes,
                "a response",
                &stats,
            )
            .await
            {
                Ok(b) => String::from_utf8(b)
                    .map(CapValue::Text)
                    .map_err(|_| CapFailure::Failed("the body is not UTF-8".into())),
                Err(e) => Err(CapFailure::Failed(e.to_string())),
            }
        }
        Ok(r) => Err(CapFailure::Status(r.status)),
    }
}
