//! The guest's requests, carried out on the web (`docs/WEB.md` has the table): a server function
//! call and a `GET` on the page's origin over HTTP, the store in the page's memory, and a
//! navigation as a full page load once the call that asked for it returns. What the web shell
//! has no way to carry out without a prompt of its own (another origin's `GET`, the clipboard,
//! a file picker) is answered `unsupported`.
//!
//! The answers are the client runtime's, byte for byte, so a guest cannot tell which host it
//! runs on from them.

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::rc::Rc;

use rweb_host::guest::Begun;
use rweb_protocol::RpcName;
use rweb_protocol::http::{HEADER_SCHEMA, MEDIA_RPC, STATUS_SCHEMA_CONFLICT, parse_schema_header};
use rweb_view::guest::{Command, Request, Response};
use rweb_view::vocab::Outcome;

use crate::platform::{Method, Platform, WebRequest};

/// The most bytes of a response body a guest gets (a server function's answer, an origin
/// `GET`): the client runtime's bound.
pub const MAX_RESPONSE_BYTES: usize = 16 << 20;

/// The most bytes an error body is read for its message.
pub const MAX_ERROR_BYTES: usize = 4096;

/// The most bytes the page's store holds, keys and values together: the client runtime's
/// bound.
pub const MAX_STORE_BYTES: usize = 1 << 20;

/// The page's store: in memory, as long as the page.
#[derive(Debug, Default)]
pub struct Store {
    items: BTreeMap<String, String>,
    bytes: usize,
}

impl Store {
    fn get(&self, key: &str) -> Option<&str> {
        self.items.get(key).map(String::as_str)
    }

    fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        let old = self.items.get(key).map_or(0, |v| key.len() + v.len());
        let new = self.bytes - old + key.len() + value.len();
        if new > MAX_STORE_BYTES {
            return Err(format!("the store is limited to {MAX_STORE_BYTES} bytes"));
        }
        self.items.insert(key.to_owned(), value.to_owned());
        self.bytes = new;
        Ok(())
    }

    fn remove(&mut self, key: &str) {
        if let Some(v) = self.items.remove(key) {
            self.bytes -= key.len() + v.len();
        }
    }
}

/// What a request did besides its answer.
#[derive(Debug, Default)]
pub struct Effects {
    /// A navigation the guest asked for, checked: the last one wins.
    pub navigate: Option<String>,
}

/// Begins `request` (its capability was granted; the driver checked).
pub fn begin(
    platform: &Rc<dyn Platform>,
    store: &mut Store,
    effects: &mut Effects,
    request: Request,
) -> Begun {
    let number = request.number;
    let ok = |body: Vec<u8>| Begun::Now(Response::new(number, Outcome::Ok, body));
    match request.command {
        Command::Call { name, schema, body } => {
            Begun::Later(Box::pin(call(platform.clone(), number, name, schema, body)))
        }
        Command::OriginGet { path } => {
            if !path.starts_with('/') || path.starts_with("//") {
                return Begun::Now(Response::message(
                    number,
                    Outcome::Error,
                    &format!("`{path}` is not a path on this page's origin"),
                ));
            }
            Begun::Later(Box::pin(origin_get(platform.clone(), number, path)))
        }
        Command::StoreGet { key } => ok(match store.get(&key) {
            None => vec![0],
            Some(v) => [&[1][..], v.as_bytes()].concat(),
        }),
        Command::StoreSet { key, value } => match store.set(&key, &value) {
            Ok(()) => ok(Vec::new()),
            Err(m) => Begun::Now(Response::message(number, Outcome::Error, &m)),
        },
        Command::StoreRemove { key } => {
            store.remove(&key);
            ok(Vec::new())
        }
        Command::Navigate { target } => match check_target(&target) {
            Ok(()) => {
                effects.navigate = Some(target);
                ok(Vec::new())
            }
            Err(m) => Begun::Now(Response::message(number, Outcome::Error, &m)),
        },
        // The driver carries out the timers itself.
        Command::StartTimer { .. }
        | Command::StopTimer { .. }
        | Command::CrossOriginGet { .. }
        | Command::ClipboardRead
        | Command::ClipboardWrite { .. }
        | Command::PickFile
        | Command::Unknown { .. } => {
            Begun::Now(Response::new(number, Outcome::Unsupported, Vec::new()))
        }
    }
}

/// A navigation target the browser may load: a path or query on the page's origin, or an
/// `https` URL (`http` only to this machine); no control characters, white space or
/// scheme-relative URL. The browser resolves it against the page.
pub fn check_target(target: &str) -> Result<(), String> {
    let refuse = |why: &str| Err(format!("`{target}` {why}"));
    if target.is_empty() || target.len() > 8192 {
        return refuse("is not a navigation target");
    }
    if target
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return refuse("holds characters a URL cannot");
    }
    if target.starts_with("//") {
        return refuse("is a scheme-relative URL; write the scheme");
    }
    if let Some(colon) = target.find(':') {
        let scheme = &target[..colon];
        let is_scheme = !scheme.is_empty()
            && !scheme.contains(['/', '?', '#'])
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        if is_scheme {
            let rest = &target[colon + 1..];
            return match scheme.to_ascii_lowercase().as_str() {
                "https" if rest.starts_with("//") => Ok(()),
                "http" if rest.starts_with("//") && is_loopback(&rest[2..]) => Ok(()),
                "http" => refuse(
                    "is plain HTTP; only https, or http to this machine for development, may be opened",
                ),
                _ => refuse("is not an http or https URL"),
            };
        }
    }
    Ok(())
}

/// Whether the authority at the start of `rest` is this machine.
fn is_loopback(rest: &str) -> bool {
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    let host = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1"
}

/// A server function call, as the client runtime makes it: the arguments `POST`ed with the
/// schema the guest was built with; `409` is `stale`, with the server's current schema.
async fn call(
    platform: Rc<dyn Platform>,
    number: NonZeroU32,
    name: String,
    schema: u64,
    body: Vec<u8>,
) -> Response {
    let Ok(rpc) = RpcName::parse(&name) else {
        return Response::message(
            number,
            Outcome::Error,
            &format!("`{name}` is not a server function name"),
        );
    };
    let request = WebRequest {
        method: Method::Post,
        path: rpc.rpc_path(),
        headers: vec![
            ("content-type", MEDIA_RPC.to_owned()),
            (
                HEADER_SCHEMA,
                rweb_protocol::SchemaHash::from_u64(schema).to_string(),
            ),
        ],
        body,
    };
    let response = match platform.fetch(request, MAX_RESPONSE_BYTES).await {
        Ok(r) => r,
        Err(e) => return Response::message(number, Outcome::Error, &e),
    };
    match response.status {
        200 => Response::new(number, Outcome::Ok, response.body),
        STATUS_SCHEMA_CONFLICT => Response::new(
            number,
            Outcome::Stale,
            response
                .schema
                .as_deref()
                .and_then(|v| parse_schema_header(v).ok())
                .map(|c| c.as_u64().to_le_bytes().to_vec())
                .unwrap_or_default(),
        ),
        status => {
            let cut = response.body.len().min(MAX_ERROR_BYTES);
            Response::status(
                number,
                status,
                &String::from_utf8_lossy(&response.body[..cut]),
            )
        }
    }
}

/// A `GET` of `path` on the page's origin: `200` with a UTF-8 body is its text; another status
/// is that status.
async fn origin_get(platform: Rc<dyn Platform>, number: NonZeroU32, path: String) -> Response {
    let request = WebRequest {
        method: Method::Get,
        path,
        headers: Vec::new(),
        body: Vec::new(),
    };
    match platform.fetch(request, MAX_RESPONSE_BYTES).await {
        Err(e) => Response::message(number, Outcome::Error, &e),
        Ok(r) if r.status == 200 => match String::from_utf8(r.body) {
            Ok(t) => Response::new(number, Outcome::Ok, t.into_bytes()),
            Err(_) => Response::message(number, Outcome::Error, "the body is not UTF-8"),
        },
        Ok(r) => Response::status(number, r.status, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_targets_are_checked() {
        for ok in [
            "/orders/2",
            "?page=2",
            "next",
            "https://example.com/a",
            "HTTPS://example.com",
            "http://localhost:8080/x",
            "http://127.0.0.1/",
            "http://[::1]:3000/",
        ] {
            assert_eq!(check_target(ok), Ok(()), "{ok}");
        }
        for bad in [
            "",
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            "data:text/html,x",
            "//evil.example/",
            "http://example.com/",
            "http://localhost.evil.example/",
            "http://evil.example/@localhost",
            "https:evil",
            "/a b",
            "/a\nb",
            "/a\\b",
            "\u{7f}",
        ] {
            assert!(check_target(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_store_is_bounded_as_the_runtime_s() {
        let mut s = Store::default();
        let big = "x".repeat(MAX_STORE_BYTES - 1);
        s.set("k", &big).unwrap();
        assert!(s.set("j", "y").is_err());
        s.set("k", "small").unwrap();
        s.set("j", "y").unwrap();
        assert_eq!(s.get("j"), Some("y"));
        s.remove("k");
        assert_eq!(s.bytes, 2);
    }
}
