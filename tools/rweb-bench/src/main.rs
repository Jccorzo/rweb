//! Times page loads of the orders example behind a loopback proxy that adds a round-trip
//! time: the rweb browser's `--smoke` run and, for reference, the same server's HTML in a
//! Chromium-based browser over the DevTools protocol. It reports; it asserts nothing. See
//! [`HELP`] for what each clock covers.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod cdp;
mod check;
mod chrome;
mod connect;
mod error;
mod matrix;
mod process;
mod proxy;
mod report;
mod rweb;
mod server;
mod stats;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::error::{Error, Result};
use crate::matrix::Settings;
use crate::process::TempDir;
use crate::server::Server;

/// The `--help` text.
const HELP: &str = "\
rweb-bench: times page loads of the orders example through a loopback proxy that adds a
round-trip time, in the rweb browser and, for reference, in Chrome (the server's HTML).
It prints Markdown tables on stdout and writes every run as JSON to the --json file. It
asserts nothing, and writes nothing into the repository.

Build first (release), and the example's two guest modules (its server does not start
without them: its interactive pages run as their guests):
  cargo build --release -p rweb-example-orders
  cargo build --release -p rweb-browser --features gpui
  cargo run -p rweb-guest-build -- rweb-example-orders-guest
  cargo run -p rweb-guest-build -- rweb-example-orders-fulfillment-guest
then, from the repository's top directory:
  cargo run --release -p rweb-bench -- --json /tmp/runs.json

Options:
  --json FILE           where the raw runs go (required)
  --runs N              runs per case and page (default 10)
  --rtt MS              a round-trip time; repeatable (default 0, 40 and 100)
  --page PATH           a page; repeatable (default /orders, /orders/1,
                        /orders/1/actions, /handbook)
  --nav FROM TO         the in-site navigation (default /orders /orders/1)
  --no-nav              leave the navigation out
  --click PATH KEY      a page clicked, and its node's key; repeatable (default
                        /orders/1/actions refresh, and /orders/1/delivery save,
                        which submits the page's form)
  --no-click            leave the clicks out
  --connect PATH        the page requested over TLS on each kind of connection (default
                        /orders/1)
  --no-connect          leave those requests out
  --server FILE         the example server binary
                        (default target/release/rweb-example-orders)
  --server-addr ADDR    use a server already listening at ADDR instead (the click case
                        then has no row driven by a server)
  --shell-dir DIR       start the server with RWEB_SHELL_DIR=DIR (the wasm shell)
  --browser FILE        the rweb browser (default target/release/rweb-browser)
  --no-rweb             leave the rweb browser out
  --chrome FILE         Chrome (default /Applications/Google Chrome.app/Contents/MacOS/Google Chrome)
  --no-chrome           leave Chrome out
  --guard SECONDS       the longest one browser process may take (default 120)
  --shell-check         instead of timing: check the wasm shell in Chrome (needs
                        --shell-dir and the example's guest modules; see below)
  --zig-server FILE     for --shell-check: the Zig guest example's server binary
                        (default target/release/rweb-example-zig-guest)
  --node-server FILE    for --shell-check: the TypeScript example's server script, run by
                        node (or by what RWEB_NODE names)
                        (default examples/node-pages/dist/server.js)

The proxy (127.0.0.1, an ephemeral port) holds every chunk half the round-trip time in its
direction, and a new connection's first byte upstream one whole round trip more (the TCP
handshake a real network would cost). Bandwidth and loss are not modelled, and the browsers
load over plain HTTP: only the connection cases have TLS. It counts connections and bytes
per load. For an rweb process that loads two URLs, the counts are
cut when this tool reads the first line, so a connection the browser opens for its second
URL right after printing that line may be counted with the first; the times are not
affected.

Cases, each for every page at every round-trip time:
  cold               a new process, empty cache and profile
  warm, same process the same URL again in the same tab, right after the cold load
  warm, new process  a second process on the cold run's cache (rweb) or profile (Chrome)
  navigation         the second page in the same tab of a browser that loaded the first
  link navigation    rweb only: the same, the second page followed as a link of the first
                     (--smoke-links --no-fetch-ahead)
  link navigation, fetched ahead
                     rweb only: the same, the link's answer fetched ahead first, as a
                     pointer resting on it has it (--smoke-links); the clock starts at
                     the follow
  click              the page loaded cold, then one click on it that calls a server
                     function (rweb: --smoke-click), from a handler of the click or of the
                     submit it makes: against the example as it is (the page runs as its
                     guest module) and against a second one this tool starts, whose server
                     drives the page. In Chrome only with --shell-dir; the loads of the pages
                     clicked are then timed against the second one too
  over TLS, a new connection, a resumed one, one opened ahead
                     rweb's fetcher only, in this process, against the example behind TLS
                     1.3 (a certificate this tool makes; the browser itself trusts only what
                     the system does): one page requested with nothing to go by, on a new
                     connection that resumes an earlier one's session, and on a connection
                     opened ahead (--connect)

What each clock covers:
  rweb launch to line  this tool's clock, from starting the browser process to reading
                       the URL's smoke line: process start, GPUI, the window, the load,
                       one frame laid out and painted (not presented on the display)
  rweb printed         the browser's own number: from submitting the URL (for later
                       URLs, from the previous line) to that frame; it excludes process,
                       GPUI and window start (see docs/BROWSER.md)
  rweb click to drawn answer
                       the browser's own number: from the click to the frame drawn once
                       the page has nothing left to do
  rweb request to last byte
                       from handing the fetcher the request to the end of the answer (the
                       connection cases): nothing is decoded or drawn
  Chrome launch to FCP this tool's launch time against the page's timeOrigin plus its
                       first contentful paint, on the system clock (cold runs)
  Chrome response start, FCP, LCP, DCL
                       the page's Performance Timeline, from navigation start
                       (DCL is domContentLoadedEventStart)

Before the timed runs, each browser is launched once untimed (a fresh binary's first
launch costs the system extra). Chrome runs headless with a fresh temporary profile, its
own debugging port, the rweb window's size and a device scale factor of 2. The rweb
browser opens its window briefly for each run. Nothing but loopback is used. On a page that
loads the wasm shell, Chrome's runs also have the shell's own clock:
  Chrome interactive   the shell's `rweb-interactive` mark, from navigation start: the
                       guest drew its first frame onto the page and takes clicks (on a page
                       its server drives: its stream is in, and the page takes clicks)
  Chrome click to patched DOM
                       from the click's own time to the last change of the page's DOM, by the
                       page's clock; nothing changed for a while after it

--shell-check runs the wasm shell in headless Chrome (a fresh temporary profile) against
the example server it starts with --shell-dir, and prints one line per check:
  the first frame is in the HTML before the guest runs; the guest takes the page over
  keeping the server's DOM nodes; a mouse click calls the server function and its answer
  changes the text node in place; a document page loads no script; what is typed into the
  example's form before the shell, before the guest and while the server answers stays as
  typed, Enter and the button submit it, and without scripts it shows and submits
  nothing. A page of text, links and a picture is taken over as it was written, and its
  links are followed, with scripts and without; one leads to a page of the example's other
  guest module, which is asked for then and runs that page. A long list, run by its guest and by its
  server, is taken over with room for the rows it does not hold, draws those scrolled to
  while what is seen stays where it is, and shows empty room, asking once for the last
  place, while an answer is held; without scripts it says that it is not all there. Then the
  interactive page with its logic on the server (RWEB_SERVER_DRIVEN=1): it goes live with no
  module and no worker asked for; a click changes the text in place;
  clicks made while its stream or an answer is held go up in order, once each; a lost
  answer is asked for again and its click not applied twice; a page the server dropped is
  loaded again once; answers that are malformed, too large or never end stop it at its last
  frame; leaving it tells the server; and a link is followed with no click told to the
  server. The server's own count says that a view makes one instance, and that a page left
  early, one whose shell does not load and one without scripts keep none. Its form driven so
  keeps what is typed before it is live and while an answer is held, sends it up once, submits
  once on Enter, and saves; started again, or left and gone back to, it keeps what was
  entered. Then, with a guest
  module of its own that loops forever when clicked, the guest is stopped for time, its
  frame stays with a notice, and the page still answers. Then the Zig guest example
  (examples/zig-guest, built with cargo build --release -p rweb-example-zig-guest): its
  page has no first frame, the guest draws it, counts and resets clicks, keeps the count
  in the store, and adds, moves and removes rows as the same DOM nodes. Last, a page that
  a server written in TypeScript drives (examples/node-pages, built with npm run build in
  sdk/typescript) counts a click and takes a submitted form, and its articles, a short one
  and one sent in parts, are the elements of a text, with no script and nothing loaded.
It exits 1 when a check fails, and 0 saying it skipped when Chrome is not installed.";

/// What the command line asked for.
struct Args {
    mode: Mode,
    settings: Settings,
    server: ServerChoice,
}

/// What to do.
#[derive(Debug, PartialEq)]
enum Mode {
    /// Time the loads; the raw runs go to this file.
    Bench(PathBuf),
    /// Check the wasm shell in Chrome; the Zig guest example's server binary, and the
    /// TypeScript example's script.
    ShellCheck {
        zig_server: PathBuf,
        node_server: PathBuf,
    },
}

enum ServerChoice {
    Start {
        binary: PathBuf,
        shell_dir: Option<PathBuf>,
    },
    Running(SocketAddr),
}

/// Parses the arguments after the program name; `Ok(None)` for `--help`.
fn parse(args: impl IntoIterator<Item = String>) -> std::result::Result<Option<Args>, String> {
    let mut args = args.into_iter();
    let mut json = None;
    let mut runs = 10;
    let mut rtts = Vec::new();
    let mut pages = Vec::new();
    let mut nav = Some(("/orders".to_owned(), "/orders/1".to_owned()));
    let mut clicks = Vec::new();
    let mut no_click = false;
    let mut connect = Some("/orders/1".to_owned());
    let mut server_bin = PathBuf::from("target/release/rweb-example-orders");
    let mut server_addr = None;
    let mut shell_dir = None;
    let mut rweb = Some(PathBuf::from("target/release/rweb-browser"));
    let mut chrome = Some(PathBuf::from(chrome::DEFAULT_CHROME));
    let mut guard = 120;
    let mut shell_check = false;
    let mut zig_server = PathBuf::from("target/release/rweb-example-zig-guest");
    let mut node_server = PathBuf::from("examples/node-pages/dist/server.js");
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--json" => json = Some(PathBuf::from(value("--json")?)),
            "--runs" => {
                runs = value("--runs")?
                    .parse()
                    .ok()
                    .filter(|n| (1..=1000).contains(n))
                    .ok_or("--runs is a number from 1 to 1000")?;
            }
            "--rtt" => rtts.push(
                value("--rtt")?
                    .parse()
                    .ok()
                    .filter(|ms| *ms <= 10_000)
                    .ok_or("--rtt is milliseconds, at most 10000")?,
            ),
            "--page" => {
                let p = value("--page")?;
                if !p.starts_with('/') {
                    return Err(format!("--page is a path starting with /, not `{p}`"));
                }
                pages.push(p);
            }
            "--nav" => {
                let from = value("--nav")?;
                let to = value("--nav")?;
                if !from.starts_with('/') || !to.starts_with('/') {
                    return Err("--nav takes two paths starting with /".into());
                }
                nav = Some((from, to));
            }
            "--no-nav" => nav = None,
            "--click" => {
                let page = value("--click")?;
                let key = value("--click")?;
                if !page.starts_with('/') {
                    return Err("--click takes a path starting with / and a key".into());
                }
                clicks.push((page, key));
            }
            "--no-click" => no_click = true,
            "--connect" => {
                let page = value("--connect")?;
                if !page.starts_with('/') {
                    return Err(format!("--connect is a path starting with /, not `{page}`"));
                }
                connect = Some(page);
            }
            "--no-connect" => connect = None,
            "--server" => server_bin = PathBuf::from(value("--server")?),
            "--server-addr" => {
                let a = value("--server-addr")?;
                server_addr = Some(
                    a.parse::<SocketAddr>()
                        .ok()
                        .filter(|a| a.ip().is_loopback())
                        .ok_or(format!("--server-addr is a loopback IP:PORT, not `{a}`"))?,
                );
            }
            "--shell-dir" => shell_dir = Some(PathBuf::from(value("--shell-dir")?)),
            "--browser" => rweb = Some(PathBuf::from(value("--browser")?)),
            "--no-rweb" => rweb = None,
            "--chrome" => chrome = Some(PathBuf::from(value("--chrome")?)),
            "--no-chrome" => chrome = None,
            "--guard" => {
                guard = value("--guard")?
                    .parse()
                    .ok()
                    .filter(|s| (1..=3600).contains(s))
                    .ok_or("--guard is seconds, from 1 to 3600")?;
            }
            "--shell-check" => shell_check = true,
            "--zig-server" => zig_server = PathBuf::from(value("--zig-server")?),
            "--node-server" => node_server = PathBuf::from(value("--node-server")?),
            other => return Err(format!("unexpected argument: {other}")),
        }
    }
    let mode = match (shell_check, json) {
        (true, _) if server_addr.is_some() || shell_dir.is_none() => {
            return Err("--shell-check needs --shell-dir and a server this tool starts".into());
        }
        (true, _) => Mode::ShellCheck {
            zig_server,
            node_server,
        },
        (false, json) => Mode::Bench(json.ok_or("--json FILE is required")?),
    };
    if rtts.is_empty() {
        rtts = vec![0, 40, 100];
    }
    if pages.is_empty() {
        pages = ["/orders", "/orders/1", "/orders/1/actions", "/handbook"]
            .map(str::to_owned)
            .to_vec();
    }
    if no_click {
        clicks.clear();
    } else if clicks.is_empty() {
        clicks = [
            ("/orders/1/actions", "refresh"),
            ("/orders/1/delivery", "save"),
        ]
        .map(|(page, key)| (page.to_owned(), key.to_owned()))
        .to_vec();
    }
    let server = match (server_addr, shell_dir) {
        (Some(_), Some(_)) => {
            return Err("--shell-dir applies to a server this tool starts".into());
        }
        (Some(addr), None) => ServerChoice::Running(addr),
        (None, shell_dir) => ServerChoice::Start {
            binary: server_bin,
            shell_dir,
        },
    };
    Ok(Some(Args {
        mode,
        settings: Settings {
            runs,
            rtts,
            pages,
            nav,
            clicks,
            connect,
            rweb,
            chrome,
            guard: Duration::from_secs(guard),
        },
        server,
    }))
}

fn main() {
    let args = match parse(std::env::args().skip(1)) {
        Ok(Some(args)) => args,
        Ok(None) => {
            println!("{HELP}");
            return;
        }
        Err(e) => {
            eprintln!("{e}\nsee rweb-bench --help");
            std::process::exit(2);
        }
    };
    let outcome = match args.mode {
        Mode::ShellCheck {
            ref zig_server,
            ref node_server,
        } => shell_check(&args, zig_server, node_server),
        Mode::Bench(_) => bench(args).map(|()| true),
    };
    match outcome {
        Ok(true) => {}
        Ok(false) => std::process::exit(1),
        Err(e) => {
            eprintln!("rweb-bench: {e}");
            std::process::exit(1);
        }
    }
}

/// `--shell-check`: `Ok(false)` when a check failed.
fn shell_check(args: &Args, zig_server: &Path, node_server: &Path) -> Result<bool> {
    let ServerChoice::Start {
        binary,
        shell_dir: Some(shell_dir),
    } = &args.server
    else {
        return Err(Error::new("--shell-check needs --shell-dir"));
    };
    let Some(chrome) = args
        .settings
        .chrome
        .as_ref()
        .filter(|c| matrix::exists("Chrome", c).is_ok())
    else {
        println!("skipped: Chrome is not installed (see --chrome); nothing was checked");
        return Ok(true);
    };
    matrix::exists("the example server", binary)?;
    matrix::exists("the Zig guest example's server", zig_server)?;
    matrix::exists("the TypeScript example's server", node_server)?;
    let tmp = TempDir::new(&format!("rweb-shell-check-{}", std::process::id()))?;
    let servers = check::Servers {
        orders: binary,
        zig: zig_server,
        node: node_server,
    };
    check::run(chrome, servers, shell_dir, args.settings.guard, &tmp)
}

fn bench(mut args: Args) -> Result<()> {
    let Mode::Bench(json) = &args.mode else {
        return Err(Error::new("not a timing run"));
    };
    let json = json.clone();
    if let Some(bin) = &args.settings.rweb {
        matrix::exists("the rweb browser", bin)?;
    }
    if let Some(bin) = args.settings.chrome.clone()
        && matrix::exists("Chrome", &bin).is_err()
    {
        eprintln!(
            "Chrome is not installed at {}: timing rweb only",
            bin.display()
        );
        args.settings.chrome = None;
    }
    if args.settings.rweb.is_none() && args.settings.chrome.is_none() {
        return Err(Error::new("no browser to time"));
    }
    let server = match &args.server {
        ServerChoice::Running(addr) => Server::running(*addr),
        ServerChoice::Start { binary, shell_dir } => {
            matrix::exists("the example server", binary)?;
            Server::start(binary, shell_dir.as_deref())?
        }
    };
    // The same example, driving its interactive pages itself.
    let driving = match &args.server {
        ServerChoice::Start { binary, shell_dir }
            if !args.settings.clicks.is_empty()
                && (args.settings.rweb.is_some() || shell_dir.is_some()) =>
        {
            Some(Server::start_driving(binary, shell_dir.as_deref())?)
        }
        _ => None,
    };
    let shell = matches!(
        &args.server,
        ServerChoice::Start {
            shell_dir: Some(_),
            ..
        }
    );
    let started = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let tmp = TempDir::new(&format!("rweb-bench-{}", std::process::id()))?;
    eprintln!("server at http://{}", server.addr());
    let servers = matrix::Servers {
        main: server.addr(),
        driving: driving.as_ref().map(Server::addr),
        shell,
    };
    let outcome = matrix::run(&args.settings, servers, &tmp, &mut |what| {
        eprintln!("{what}");
    })?;
    let s = &args.settings;
    let path = |p: &Option<PathBuf>| p.as_ref().map(|p| p.display().to_string());
    let doc = json!({
        "tool": "rweb-bench",
        "started_unix_ms": started,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "chrome_version": outcome.chrome_version,
        "settings": {
            "runs": s.runs,
            "rtts_ms": s.rtts,
            "pages": s.pages,
            "navigation": s.nav.as_ref().map(|(a, b)| json!([a, b])),
            "clicks": s.clicks,
            "connect": s.connect,
            "rweb_browser": path(&s.rweb),
            "chrome": path(&s.chrome),
            "shell": shell,
            "chrome_poll_ms": chrome::POLL.as_millis() as u64,
        },
        "samples": outcome.samples.iter().map(report::Sample::json).collect::<Vec<Value>>(),
    });
    let text = serde_json::to_string_pretty(&doc)?;
    std::fs::write(&json, text)
        .map_err(|e| Error::new(format!("cannot write {}: {e}", json.display())))?;
    if let Some(v) = &outcome.chrome_version {
        println!("Chrome: {v}\n");
    }
    print!("{}", report::markdown(&outcome.samples));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> std::result::Result<Option<Args>, String> {
        parse(a.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn defaults() {
        let a = args(&["--json", "out.json"]).unwrap().unwrap();
        assert_eq!(a.mode, Mode::Bench(PathBuf::from("out.json")));
        assert_eq!(a.settings.runs, 10);
        assert_eq!(a.settings.rtts, [0, 40, 100]);
        assert_eq!(
            a.settings.pages,
            ["/orders", "/orders/1", "/orders/1/actions", "/handbook"]
        );
        assert_eq!(
            a.settings.nav,
            Some(("/orders".to_owned(), "/orders/1".to_owned()))
        );
        assert_eq!(
            a.settings.clicks,
            [
                ("/orders/1/actions".to_owned(), "refresh".to_owned()),
                ("/orders/1/delivery".to_owned(), "save".to_owned())
            ]
        );
        assert_eq!(a.settings.connect.as_deref(), Some("/orders/1"));
        assert!(a.settings.rweb.is_some() && a.settings.chrome.is_some());
        assert!(matches!(
            a.server,
            ServerChoice::Start {
                shell_dir: None,
                ..
            }
        ));
    }

    #[test]
    fn choices() {
        let a = args(&[
            "--json",
            "o",
            "--runs",
            "3",
            "--rtt",
            "20",
            "--rtt",
            "0",
            "--page",
            "/handbook",
            "--no-nav",
            "--no-click",
            "--no-connect",
            "--no-chrome",
            "--server-addr",
            "127.0.0.1:3000",
        ])
        .unwrap()
        .unwrap();
        assert_eq!(a.settings.runs, 3);
        assert_eq!(a.settings.rtts, [20, 0]);
        assert_eq!(a.settings.pages, ["/handbook"]);
        assert_eq!(a.settings.nav, None);
        assert_eq!(a.settings.clicks, []);
        assert_eq!(a.settings.connect, None);
        assert!(a.settings.chrome.is_none());
        let c = args(&["--json", "o", "--click", "/a", "k", "--click", "/b", "l"]);
        assert_eq!(
            c.unwrap().unwrap().settings.clicks,
            [("/a", "k"), ("/b", "l")].map(|(p, k)| (p.to_owned(), k.to_owned()))
        );
        // There is no switch to run pages interpreted.
        assert!(args(&["--json", "o", "--interpreted"]).is_err());
        assert!(matches!(a.server, ServerChoice::Running(addr) if addr.port() == 3000));
        assert!(args(&["--help"]).unwrap().is_none());
        let c = args(&["--shell-check", "--shell-dir", "d"])
            .unwrap()
            .unwrap();
        assert_eq!(
            c.mode,
            Mode::ShellCheck {
                zig_server: PathBuf::from("target/release/rweb-example-zig-guest"),
                node_server: PathBuf::from("examples/node-pages/dist/server.js"),
            }
        );
        let c = args(&[
            "--shell-check",
            "--shell-dir",
            "d",
            "--zig-server",
            "z",
            "--node-server",
            "n",
        ])
        .unwrap()
        .unwrap();
        assert_eq!(
            c.mode,
            Mode::ShellCheck {
                zig_server: PathBuf::from("z"),
                node_server: PathBuf::from("n"),
            }
        );
    }

    #[test]
    fn mistakes_are_named() {
        for (bad, says) in [
            (&["--runs", "3"][..], "--json FILE is required"),
            (&["--json", "o", "--runs", "0"][..], "--runs"),
            (&["--json", "o", "--rtt", "fast"][..], "--rtt"),
            (&["--json", "o", "--page", "orders"][..], "starting with /"),
            (&["--json", "o", "--nav", "/a"][..], "--nav needs a value"),
            (&["--json", "o", "--click", "a", "k"][..], "--click takes"),
            (
                &["--json", "o", "--connect", "a"][..],
                "--connect is a path",
            ),
            (
                &["--json", "o", "--server-addr", "10.0.0.1:80"][..],
                "loopback",
            ),
            (
                &[
                    "--json",
                    "o",
                    "--server-addr",
                    "127.0.0.1:1",
                    "--shell-dir",
                    "d",
                ][..],
                "--shell-dir",
            ),
            (&["--json", "o", "--frob"][..], "unexpected argument"),
            (&["--shell-check"][..], "--shell-check needs --shell-dir"),
            (
                &[
                    "--shell-check",
                    "--shell-dir",
                    "d",
                    "--server-addr",
                    "127.0.0.1:1",
                ][..],
                "a server this tool starts",
            ),
        ] {
            let e = args(bad).err().unwrap_or_default();
            assert!(e.contains(says), "{bad:?}: {e}");
        }
    }
}
