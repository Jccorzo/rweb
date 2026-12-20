//! Child processes: killed when dropped, their output read line by line with the time each
//! line arrived, and temporary directories removed when dropped.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, ExitStatus};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The most stderr lines kept for an error message.
const STDERR_TAIL: usize = 20;
/// The longest line read; longer ones are cut.
const LINE_BYTES: u64 = 64 * 1024;

/// A child that is killed (and reaped) when dropped, unless it already exited.
pub struct ChildGuard {
    child: Child,
}

impl ChildGuard {
    /// Guards `child`.
    pub fn new(child: Child) -> Self {
        Self { child }
    }

    /// The child.
    pub fn child(&mut self) -> &mut Child {
        &mut self.child
    }

    /// Waits up to `limit` for the child to exit; kills it after that.
    pub fn wait_for(&mut self, limit: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + limit;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return Some(status),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                _ => {
                    let _ = self.child.kill();
                    return self.child.wait().ok();
                }
            }
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

/// A line of a child's output and when it was read.
pub type TimedLine = (Instant, String);

/// Reads `out` on a thread, sending each line with the time it was read; the channel closes
/// at the end of the output.
pub fn timed_lines(out: impl Read + Send + 'static) -> Receiver<TimedLine> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(out);
        loop {
            let mut buf = Vec::new();
            match (&mut reader).take(LINE_BYTES).read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            let at = Instant::now();
            let line = String::from_utf8_lossy(&buf).trim_end().to_owned();
            if tx.send((at, line)).is_err() {
                return;
            }
        }
    });
    rx
}

/// The next line before `deadline`: `Ok(None)` at the end of the output, `Err(())` at the
/// deadline.
pub fn next_line(rx: &Receiver<TimedLine>, deadline: Instant) -> Result<Option<TimedLine>, ()> {
    let left = deadline.saturating_duration_since(Instant::now());
    match rx.recv_timeout(left) {
        Ok(line) => Ok(Some(line)),
        Err(RecvTimeoutError::Disconnected) => Ok(None),
        Err(RecvTimeoutError::Timeout) => Err(()),
    }
}

/// The last lines of a child's stderr, kept as they are read (drained so the child never
/// blocks on a full pipe).
#[derive(Clone, Default)]
pub struct Tail(Arc<Mutex<VecDeque<String>>>);

impl Tail {
    /// Drains `err` on a thread into a new tail.
    pub fn drain(err: impl Read + Send + 'static) -> Self {
        let tail = Self::default();
        let keep = tail.clone();
        let rx = timed_lines(err);
        std::thread::spawn(move || {
            for (_, line) in rx {
                let mut lines = keep.0.lock().unwrap_or_else(PoisonError::into_inner);
                if lines.len() == STDERR_TAIL {
                    lines.pop_front();
                }
                lines.push_back(line);
            }
        });
        tail
    }

    /// The kept lines, joined.
    pub fn text(&self) -> String {
        let lines = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        lines.iter().cloned().collect::<Vec<_>>().join(" | ")
    }
}

/// A directory removed (with everything in it) when dropped.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    /// A new, empty directory named `name` under the system's temporary directory; one left
    /// there by an earlier run is removed first.
    pub fn new(name: &str) -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(name);
        if path.exists() {
            std::fs::remove_dir_all(&path)?;
        }
        std::fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    /// A new, empty directory `name` inside this one.
    pub fn child(&self, name: &str) -> std::io::Result<PathBuf> {
        let path = self.path.join(name);
        if path.exists() {
            std::fs::remove_dir_all(&path)?;
        }
        std::fs::create_dir_all(&path)?;
        Ok(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}
