//! The server under test: the orders example (or, for `--shell-check`, the Zig guest
//! example or the one written in TypeScript), started on an ephemeral loopback port (or one
//! already running, given by address).

use std::io::Write;
use std::net::SocketAddr;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::process::{ChildGuard, Tail, TimedLine, next_line, timed_lines};

/// How long the server may take to say where it listens.
const START_GUARD: Duration = Duration::from_secs(60);

/// How long the server may take to say how many pages are live.
const COUNT_GUARD: Duration = Duration::from_secs(20);

/// The server: its address, and its process when the tool started it.
pub struct Server {
    addr: SocketAddr,
    child: Option<ChildGuard>,
    /// What one that says how many pages are live writes ([`Server::live_pages`]).
    lines: Option<Receiver<TimedLine>>,
}

impl Server {
    /// A server already running at `addr`.
    pub fn running(addr: SocketAddr) -> Self {
        Self {
            addr,
            child: None,
            lines: None,
        }
    }

    /// Starts the example binary at `binary` on `127.0.0.1:0`, with the wasm shell from
    /// `shell_dir` when given, and waits for the line saying where it listens.
    pub fn start(binary: &Path, shell_dir: Option<&Path>) -> Result<Self> {
        Self::start_with(binary, shell_dir, None)
    }

    /// The same, its interactive pages driven by the server (`RWEB_SERVER_DRIVEN`).
    pub fn start_driving(binary: &Path, shell_dir: Option<&Path>) -> Result<Self> {
        let mut cmd = Command::new(binary);
        cmd.env("RWEB_SERVER_DRIVEN", "1").stdin(Stdio::null());
        Self::launch(cmd, binary, shell_dir, None)
    }

    /// [`Server::start_driving`], for [`Server::live_pages`] and [`Server::move_parcel`]: no parcel
    /// moves by itself.
    pub fn start_counting(binary: &Path, shell_dir: Option<&Path>) -> Result<Self> {
        let mut cmd = Command::new(binary);
        cmd.env("RWEB_SERVER_DRIVEN", "1")
            .env("RWEB_LIVE_PAGES", "1")
            .env("RWEB_PARCELS_MS", "0")
            .stdin(Stdio::piped());
        Self::launch(cmd, binary, shell_dir, None)
    }

    /// The TypeScript example, `script`, run by the `node` that `RWEB_NODE` names.
    pub fn start_node(script: &Path, shell_dir: &Path) -> Result<Self> {
        let node = std::env::var_os("RWEB_NODE").unwrap_or_else(|| "node".into());
        let mut cmd = Command::new(&node);
        cmd.arg(script)
            .env("PORT", "0")
            .env_remove("HOST")
            .stdin(Stdio::null());
        Self::launch(cmd, Path::new(&node), Some(shell_dir), None)
    }

    /// How many of the pages it drives are live now, by its own count. Only one started with
    /// [`Server::start_counting`] says.
    pub fn live_pages(&mut self) -> Result<usize> {
        self.told("\n")
    }

    /// Moves the parcel of order `id` one step on, there: nobody's page did it. Only one started
    /// with [`Server::start_counting`] can.
    pub fn move_parcel(&mut self, id: u32) -> Result<()> {
        self.told(&format!("move {id}\n")).map(drop)
    }

    /// How many pages are live once the server read `line`.
    fn told(&mut self, line: &str) -> Result<usize> {
        let (Some(child), Some(lines)) = (&mut self.child, &self.lines) else {
            return Err(Error::new("this server does not count its pages"));
        };
        let stdin = child.child().stdin.as_mut();
        stdin
            .ok_or(Error::new("no stdin"))?
            .write_all(line.as_bytes())
            .map_err(|e| Error::new(format!("the server cannot be asked: {e}")))?;
        let deadline = Instant::now() + COUNT_GUARD;
        while let Ok(Some((_, line))) = next_line(lines, deadline) {
            if let Some(n) = line.strip_prefix("live pages: ") {
                return n
                    .parse()
                    .map_err(|_| Error::new(format!("the server says `{line}`")));
            }
        }
        Err(Error::new(
            "the server does not say how many pages are live",
        ))
    }

    /// [`Server::start`], with the guest module in the file `guest` instead of the ones the
    /// example finds (`RWEB_GUEST_MODULE`).
    pub fn start_with(
        binary: &Path,
        shell_dir: Option<&Path>,
        guest: Option<&Path>,
    ) -> Result<Self> {
        let mut cmd = Command::new(binary);
        cmd.env_remove("RWEB_SERVER_DRIVEN").stdin(Stdio::null());
        Self::launch(cmd, binary, shell_dir, guest)
    }

    fn launch(
        mut cmd: Command,
        binary: &Path,
        shell_dir: Option<&Path>,
        guest: Option<&Path>,
    ) -> Result<Self> {
        cmd.env("RWEB_ADDR", "127.0.0.1:0")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        match shell_dir {
            Some(dir) => cmd.env("RWEB_SHELL_DIR", dir),
            None => cmd.env_remove("RWEB_SHELL_DIR"),
        };
        match guest {
            Some(file) => cmd.env("RWEB_GUEST_MODULE", file),
            None => cmd.env_remove("RWEB_GUEST_MODULE"),
        };
        let mut child = ChildGuard::new(
            cmd.spawn()
                .map_err(|e| Error::new(format!("cannot start {}: {e}", binary.display())))?,
        );
        let out = child.child().stdout.take().ok_or(Error::new("no stdout"))?;
        let err = child.child().stderr.take().ok_or(Error::new("no stderr"))?;
        let tail = Tail::drain(err);
        let lines = timed_lines(out);
        let deadline = Instant::now() + START_GUARD;
        loop {
            match next_line(&lines, deadline) {
                Ok(Some((_, line))) => {
                    if let Some(addr) = parse_listening(&line) {
                        // `lines` keeps the pipe drained, read or not.
                        return Ok(Self {
                            addr,
                            child: Some(child),
                            lines: Some(lines),
                        });
                    }
                }
                Ok(None) => {
                    return Err(Error::new(format!(
                        "the server exited before listening: {}",
                        tail.text()
                    )));
                }
                Err(()) => {
                    return Err(Error::new(format!(
                        "the server did not say where it listens within {}s",
                        START_GUARD.as_secs()
                    )));
                }
            }
        }
    }

    /// Where it listens.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
}

/// The address in an example's `serving the <name> example on http://ADDR/<path>` line, or in
/// the TypeScript one's, `listening on http://ADDR (...)`.
pub fn parse_listening(line: &str) -> Option<SocketAddr> {
    let addr = if let Some(rest) = line.strip_prefix("listening on http://") {
        rest.split_once(' ')?.0
    } else {
        let rest = line.strip_prefix("serving the ")?;
        rest.split_once(" example on http://")?.1.split_once('/')?.0
    };
    addr.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_listening_line() {
        assert_eq!(
            parse_listening("serving the orders example on http://127.0.0.1:52011/orders"),
            Some("127.0.0.1:52011".parse().unwrap())
        );
        assert_eq!(
            parse_listening("serving the zig guest example on http://127.0.0.1:52012/counter"),
            Some("127.0.0.1:52012".parse().unwrap())
        );
        assert_eq!(
            parse_listening("listening on http://127.0.0.1:52013 (zstd: native)"),
            Some("127.0.0.1:52013".parse().unwrap())
        );
        assert_eq!(parse_listening("serving the wasm shell from x"), None);
        assert_eq!(
            parse_listening("serving the orders example on http://nowhere/orders"),
            None
        );
    }
}
