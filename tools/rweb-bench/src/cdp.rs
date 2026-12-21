//! A small client for the DevTools protocol: JSON commands over one WebSocket to a browser
//! on loopback, answered by id; events are read and dropped, except those of a domain asked for
//! ([`Cdp::keep_events`]), which are kept, at most [`MAX_EVENTS`], until taken.

use std::net::TcpStream;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tungstenite::{Message, WebSocket};

use crate::error::{Error, Result};

/// How long one read waits before the deadline is looked at again.
const READ_SLICE: Duration = Duration::from_millis(250);

/// The most events kept until taken; later ones are dropped and counted.
pub const MAX_EVENTS: usize = 10_000;

/// A DevTools connection.
pub struct Cdp {
    ws: WebSocket<TcpStream>,
    next_id: u64,
    /// The method prefix (`Network.`) of the events kept.
    keep: Option<String>,
    events: Vec<Value>,
    dropped: usize,
}

impl Cdp {
    /// Connects to `ws_url` (`ws://127.0.0.1:PORT/...`; only loopback hosts are accepted).
    pub fn connect(ws_url: &str) -> Result<Self> {
        let host_port = loopback_host_port(ws_url)
            .ok_or_else(|| Error::new(format!("not a loopback DevTools address: {ws_url}")))?;
        let stream = TcpStream::connect(host_port)?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        let (ws, _) = tungstenite::client(ws_url, stream).map_err(|e| match e {
            tungstenite::HandshakeError::Failure(e) => Error::from(e),
            tungstenite::HandshakeError::Interrupted(_) => {
                Error::new("the DevTools handshake did not finish")
            }
        })?;
        ws.get_ref().set_read_timeout(Some(READ_SLICE))?;
        Ok(Self {
            ws,
            next_id: 1,
            keep: None,
            events: Vec::new(),
            dropped: 0,
        })
    }

    /// Keeps the events whose method starts with `prefix` (`Network.`) from now on.
    pub fn keep_events(&mut self, prefix: &str) {
        self.keep = Some(prefix.to_owned());
    }

    /// The events kept since the last call, and how many were dropped over [`MAX_EVENTS`].
    pub fn take_events(&mut self) -> (Vec<Value>, usize) {
        (
            std::mem::take(&mut self.events),
            std::mem::take(&mut self.dropped),
        )
    }

    /// Sends `method` with `params` (to the target attached as `session`, if given) and waits
    /// until `deadline` for its answer: the `result`, or the protocol's error as an error.
    pub fn call(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: Value,
        deadline: Instant,
    ) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            message["sessionId"] = Value::from(s);
        }
        self.ws.send(Message::text(message.to_string()))?;
        loop {
            if Instant::now() >= deadline {
                return Err(Error::new(format!("no answer to {method} in time")));
            }
            let text = match self.ws.read() {
                Ok(Message::Text(t)) => t,
                Ok(Message::Close(_)) => {
                    return Err(Error::new("the browser closed the DevTools connection"));
                }
                Ok(_) => continue,
                Err(tungstenite::Error::Io(e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            let answer: Value = serde_json::from_str(text.as_str())?;
            if answer.get("id").is_none() {
                let kept = self.keep.as_deref().is_some_and(|k| {
                    answer
                        .get("method")
                        .and_then(Value::as_str)
                        .is_some_and(|m| m.starts_with(k))
                });
                if kept {
                    if self.events.len() < MAX_EVENTS {
                        self.events.push(answer);
                    } else {
                        self.dropped += 1;
                    }
                }
                continue;
            }
            if answer.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = answer.get("error") {
                return Err(Error::new(format!("{method}: {error}")));
            }
            return Ok(answer.get("result").cloned().unwrap_or(Value::Null));
        }
    }
}

/// `host:port` of a `ws://` URL whose host is loopback.
fn loopback_host_port(ws_url: &str) -> Option<&str> {
    let rest = ws_url.strip_prefix("ws://")?;
    let host_port = rest.split('/').next()?;
    let host = match host_port.rsplit_once(':') {
        Some((host, port)) if port.parse::<u16>().is_ok() => host,
        _ => return None,
    };
    matches!(host, "127.0.0.1" | "localhost" | "[::1]").then_some(host_port)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_addresses() {
        assert_eq!(
            loopback_host_port("ws://127.0.0.1:9222/devtools/browser/ab-cd"),
            Some("127.0.0.1:9222")
        );
        assert_eq!(
            loopback_host_port("ws://[::1]:9222/devtools/browser/x"),
            Some("[::1]:9222")
        );
        assert_eq!(loopback_host_port("ws://example.com:9222/x"), None);
        assert_eq!(loopback_host_port("ws://127.0.0.1/x"), None);
        assert_eq!(loopback_host_port("wss://127.0.0.1:1/x"), None);
    }
}
