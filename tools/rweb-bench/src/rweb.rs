//! The rweb browser's clock: its `--smoke` run, one process per run, timed by the browser
//! (the milliseconds each line prints) and by this tool (process launch to each line).

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::process::{ChildGuard, Tail, next_line, timed_lines};
use crate::proxy::Counts;

/// One line of a smoke run, parsed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SmokeLine {
    /// `ok <url> <state> <ms> [first-frame <ms> [click <ms>]]`.
    Ok {
        /// The URL.
        url: String,
        /// The runtime tab's state when the frame was drawn.
        state: String,
        /// The browser's milliseconds from that URL's start to its drawn frame.
        ms: u64,
        /// The browser's milliseconds from that URL's start to the first frame that showed
        /// the page (the server's first frame, when one was drawn before the page was
        /// interactive). `None` from a browser that does not print it.
        first_frame: Option<u64>,
        /// The browser's milliseconds from its click on the page (`--smoke-click`) to the
        /// frame drawn once the page had nothing left to do. `None` when it made none.
        click: Option<u64>,
    },
    /// `error <url> <reason>`.
    Error {
        /// The URL.
        url: String,
        /// Why.
        reason: String,
    },
}

/// Parses a smoke line; `None` for anything else the browser prints.
pub fn parse_smoke_line(line: &str) -> Option<SmokeLine> {
    let mut words = line.splitn(3, ' ');
    match (words.next()?, words.next()?, words.next()) {
        ("ok", url, Some(rest)) => {
            let mut fields = rest.split(' ');
            let state = fields.next()?;
            let ms = fields.next()?.parse().ok()?;
            let mut clocks = [("first-frame", None), ("click", None)];
            for (name, value) in &mut clocks {
                match fields.next() {
                    None => break,
                    Some(field) if field == *name => *value = Some(fields.next()?.parse().ok()?),
                    Some(_) => return None,
                }
            }
            if fields.next().is_some() {
                return None;
            }
            let [(_, first_frame), (_, click)] = clocks;
            Some(SmokeLine::Ok {
                url: url.to_owned(),
                state: state.to_owned(),
                ms,
                first_frame,
                click,
            })
        }
        ("error", url, reason) => Some(SmokeLine::Error {
            url: url.to_owned(),
            reason: reason.unwrap_or_default().to_owned(),
        }),
        _ => None,
    }
}

/// A smoke line as the tool saw it.
#[derive(Clone, Debug)]
pub struct Seen {
    /// When the line was read.
    pub at: Instant,
    /// The line.
    pub line: SmokeLine,
    /// The proxy's counters just after it was read.
    pub counts: Counts,
}

/// One process's smoke run.
#[derive(Debug)]
pub struct Smoked {
    /// When the process was started.
    pub spawned: Instant,
    /// Its smoke lines, in order.
    pub seen: Vec<Seen>,
    /// Why the run ended early: the process did not print every line in time, or exited
    /// without them.
    pub failure: Option<String>,
}

/// Runs `binary --smoke URL ...` (with `flags`) with `home` as its home directory (so its
/// caches and kept modules live there), reading each smoke line as it comes and taking `counts`
/// then. The process is killed if it has not finished within
/// `guard`.
pub fn smoke(
    binary: &Path,
    home: &Path,
    urls: &[String],
    flags: &[&str],
    guard: Duration,
    counts: &dyn Fn() -> Counts,
) -> Result<Smoked> {
    let mut cmd = Command::new(binary);
    cmd.args(flags);
    for url in urls {
        cmd.arg("--smoke").arg(url);
    }
    cmd.env("HOME", home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let spawned = Instant::now();
    let mut child = ChildGuard::new(
        cmd.spawn()
            .map_err(|e| Error::new(format!("cannot start {}: {e}", binary.display())))?,
    );
    let out = child.child().stdout.take().ok_or(Error::new("no stdout"))?;
    let err = child.child().stderr.take().ok_or(Error::new("no stderr"))?;
    let tail = Tail::drain(err);
    let lines = timed_lines(out);
    let deadline = spawned + guard;
    let mut seen = Vec::new();
    let mut failure = None;
    while seen.len() < urls.len() {
        match next_line(&lines, deadline) {
            Ok(Some((at, text))) => {
                if let Some(line) = parse_smoke_line(&text) {
                    let error = matches!(line, SmokeLine::Error { .. });
                    seen.push(Seen {
                        at,
                        line,
                        counts: counts(),
                    });
                    if error {
                        break;
                    }
                }
            }
            Ok(None) => {
                failure = Some(format!(
                    "the browser exited after {} of {} lines: {}",
                    seen.len(),
                    urls.len(),
                    tail.text()
                ));
                break;
            }
            Err(()) => {
                failure = Some(format!(
                    "no line from the browser within {}s",
                    guard.as_secs()
                ));
                break;
            }
        }
    }
    // It exits by itself after its last line.
    child.wait_for(Duration::from_secs(10));
    Ok(Smoked {
        spawned,
        seen,
        failure,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoke_lines_parse() {
        assert_eq!(
            parse_smoke_line("ok http://127.0.0.1:5/orders ready 37"),
            Some(SmokeLine::Ok {
                url: "http://127.0.0.1:5/orders".into(),
                state: "ready".into(),
                ms: 37,
                first_frame: None,
                click: None,
            })
        );
        assert_eq!(
            parse_smoke_line("ok http://h/orders/1/actions ready 90 first-frame 21"),
            Some(SmokeLine::Ok {
                url: "http://h/orders/1/actions".into(),
                state: "ready".into(),
                ms: 90,
                first_frame: Some(21),
                click: None,
            })
        );
        assert_eq!(
            parse_smoke_line("ok http://h/a ready 90 first-frame 21 click 44"),
            Some(SmokeLine::Ok {
                url: "http://h/a".into(),
                state: "ready".into(),
                ms: 90,
                first_frame: Some(21),
                click: Some(44),
            })
        );
        assert_eq!(parse_smoke_line("ok http://h/a ready 9 click 4"), None);
        assert_eq!(parse_smoke_line("ok http://h/x ready 9 first-frame"), None);
        assert_eq!(
            parse_smoke_line("ok http://h/x ready 9 first-frame x"),
            None
        );
        assert_eq!(parse_smoke_line("ok http://h/x ready 9 frame 3"), None);
        assert_eq!(
            parse_smoke_line("ok http://h/x ready 9 first-frame 3 4"),
            None
        );
        assert_eq!(
            parse_smoke_line("error http://h/x http://h/x answered 404"),
            Some(SmokeLine::Error {
                url: "http://h/x".into(),
                reason: "http://h/x answered 404".into()
            })
        );
        assert_eq!(parse_smoke_line("ok http://h/x ready"), None);
        assert_eq!(parse_smoke_line("ok http://h/x ready soon"), None);
        assert_eq!(parse_smoke_line("[gpui] some log"), None);
        assert_eq!(parse_smoke_line(""), None);
    }
}
