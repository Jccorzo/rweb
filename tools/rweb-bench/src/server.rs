//! The server under test: the orders example (or, for `--shell-check`, the Zig guest
//! example), started on an ephemeral loopback port (or one already running, given by
//! address).

use std::net::SocketAddr;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::process::{ChildGuard, Tail, next_line, timed_lines};

/// How long the server may take to say where it listens.
const START_GUARD: Duration = Duration::from_secs(60);

/// The server: its address, and its process when the tool started it.
pub struct Server {
    addr: SocketAddr,
    _child: Option<ChildGuard>,
}

impl Server {
    /// A server already running at `addr`.
    pub fn running(addr: SocketAddr) -> Self {
        Self { addr, _child: None }
    }

    /// Starts the example binary at `binary` on `127.0.0.1:0`, with the wasm shell from
    /// `shell_dir` when given, and waits for the line saying where it listens.
    pub fn start(binary: &Path, shell_dir: Option<&Path>) -> Result<Self> {
        Self::start_with(binary, shell_dir, None)
    }

    /// The same, its interactive pages driven by the server (`RWEB_SERVER_DRIVEN`).
    pub fn start_driving(binary: &Path, shell_dir: Option<&Path>) -> Result<Self> {
        let mut cmd = Command::new(binary);
        cmd.env("RWEB_SERVER_DRIVEN", "1");
        Self::launch(cmd, binary, shell_dir, None)
    }

    /// [`Server::start`], with the guest module in the file `guest` instead of the one the
    /// example finds (`RWEB_GUEST_MODULE`).
    pub fn start_with(
        binary: &Path,
        shell_dir: Option<&Path>,
        guest: Option<&Path>,
    ) -> Result<Self> {
        let mut cmd = Command::new(binary);
        cmd.env_remove("RWEB_SERVER_DRIVEN");
        Self::launch(cmd, binary, shell_dir, guest)
    }

    fn launch(
        mut cmd: Command,
        binary: &Path,
        shell_dir: Option<&Path>,
        guest: Option<&Path>,
    ) -> Result<Self> {
        cmd.env("RWEB_ADDR", "127.0.0.1:0")
            .stdin(Stdio::null())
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
                        // The rest of its output is not read; keep the pipe drained.
                        std::thread::spawn(move || for _ in lines {});
                        return Ok(Self {
                            addr,
                            _child: Some(child),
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

/// The address in an example's `serving the <name> example on http://ADDR/<path>` line.
pub fn parse_listening(line: &str) -> Option<SocketAddr> {
    let rest = line.strip_prefix("serving the ")?;
    let (_, url) = rest.split_once(" example on http://")?;
    let (addr, _) = url.split_once('/')?;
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
        assert_eq!(parse_listening("serving the wasm shell from x"), None);
        assert_eq!(
            parse_listening("serving the orders example on http://nowhere/orders"),
            None
        );
    }
}
