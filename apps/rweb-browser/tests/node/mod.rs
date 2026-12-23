//! The example written in TypeScript (`examples/node-pages`) under Node, for the tests that
//! compare it with the Rust server or drive it from the browser: started on a loopback port it
//! picks, stopped when dropped. Such a test is ignored by default; `tests/node_pages.rs` says
//! how to run one.

#![allow(dead_code)]

use std::future::Future;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::pin::Pin;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn node() -> String {
    std::env::var("RWEB_NODE").unwrap_or_else(|_| "node".to_owned())
}

/// The example's server under Node on a loopback port it picks, killed when dropped.
pub struct NodeServer {
    child: Child,
    /// The host and port it listens on.
    pub addr: String,
    /// How it compresses first frames: `native` (Node's zstd) or `raw` (raw blocks).
    pub zstd: String,
}

impl NodeServer {
    /// Starts it with the example's own environment variables `env` set, and no others of them:
    /// but its parcels move on only when a page's button moves them, never with time.
    pub fn start(env: &[(&str, &str)]) -> Self {
        let script = repo_root().join("examples/node-pages/dist/server.js");
        assert!(
            script.is_file(),
            "this test needs the built TypeScript package and example: no {}; run `npm ci --ignore-scripts && npm run build` in sdk/typescript",
            script.display()
        );
        let mut command = Command::new(node());
        command
            .arg(&script)
            .env("PORT", "0")
            .env("HOST", "127.0.0.1")
            .env("RWEB_PARCELS_MS", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        for name in ["RWEB_ZSTD", "RWEB_MAX_PAGES", "RWEB_IDLE_MS"] {
            command.env_remove(name);
        }
        command.envs(env.iter().copied());
        let child = command.spawn().unwrap_or_else(|e| {
            panic!(
                "this test needs Node: cannot run `{}` ({e}); install Node 20 or later, or name it in RWEB_NODE",
                node()
            )
        });
        // From here on, dropping `server` kills the process, whatever happens next.
        let mut server = Self {
            child,
            addr: String::new(),
            zstd: String::new(),
        };
        let stdout = server.child.stdout.take().expect("stdout is piped");
        let mut line = String::new();
        BufReader::new(stdout)
            .read_line(&mut line)
            .expect("the server writes a line");
        // `listening on http://127.0.0.1:PORT (zstd: native)`
        let rest = line
            .trim()
            .strip_prefix("listening on http://")
            .unwrap_or_else(|| panic!("the Node server did not start: {line:?}"));
        let (addr, zstd) = rest.split_once(" (zstd: ").expect("its zstd");
        server.addr = addr.to_owned();
        server.zstd = zstd.trim_end_matches(')').to_owned();
        server
    }
}

impl Drop for NodeServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Unpark(std::thread::Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Runs `f` on this thread to its end, parking between wakes (the deadline only guards
/// against a deadlock).
pub fn block_on<T>(f: impl Future<Output = T> + 'static) -> T {
    let mut f: Pin<Box<dyn Future<Output = T>>> = Box::pin(f);
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        assert!(Instant::now() < deadline, "deadlock guard: nothing moved");
        std::thread::park_timeout(Duration::from_secs(1));
    }
}
