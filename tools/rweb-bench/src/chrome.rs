//! Chrome's clock: the installed Chrome, headless, with a fresh profile, driven over the
//! DevTools protocol; the page's own timings read from its Performance Timeline.
//!
//! Chrome loads pages by navigating to them (the URL on its command line, or
//! `Page.navigate`), so it asks for them as any navigation does (`Accept: text/html, ...`) and
//! gets the server's HTML. The timings are read after the load, by evaluating a script in the
//! page; while waiting for the load the tool asks the page every [`POLL`]. A page whose HTML
//! has no content has no contentful paint; its run says so. On a page the wasm shell runs (its
//! HTML carries boot data), the tool also waits for the shell's `rweb-interactive` mark: the
//! guest took the page over and takes clicks.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::cdp::Cdp;
use crate::error::{Error, Result};
use crate::process::{ChildGuard, next_line, timed_lines};

/// Where Chrome is on macOS.
pub const DEFAULT_CHROME: &str = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";

/// How often the page is asked whether it has loaded.
pub const POLL: Duration = Duration::from_millis(25);
/// How long to wait, after the load, for the paints still missing (a page with no content
/// never has a contentful paint).
const PAINT_WAIT: Duration = Duration::from_secs(2);
/// How long to wait, after the load, for the wasm shell's `rweb-interactive` mark on a page
/// that loads the shell (it fetches and compiles the shell and the guest after the load).
const INTERACTIVE_WAIT: Duration = Duration::from_secs(20);
/// How long a page's DOM stays as it is, a few round trips aside, before the answer to a click
/// is taken to be all in.
const CLICK_QUIET: Duration = Duration::from_millis(300);
/// The window size (the rweb browser's window).
const WINDOW: &str = "--window-size=1100,800";
/// The device scale factor (a Retina display, as the rweb browser's window has on a Mac).
const SCALE: &str = "--force-device-scale-factor=2";

/// What the page says about its own load, in milliseconds from navigation start (the
/// Navigation Timing entry's `startTime`, which is 0), except `time_origin`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Timing {
    /// `location.href`.
    pub href: String,
    /// `document.readyState`.
    pub ready_state: String,
    /// `document.contentType` (the MIME type of the response).
    pub content_type: String,
    /// The navigation entry's `type` (`navigate`, `reload`, ...).
    pub nav_type: String,
    /// The navigation entry's `nextHopProtocol` (`http/1.1`, `h2`, ...).
    pub protocol: String,
    /// `performance.timeOrigin`: navigation start, in milliseconds since the Unix epoch.
    pub time_origin: f64,
    /// The first byte of the response.
    pub response_start: Option<f64>,
    /// `domContentLoadedEventStart`.
    pub dcl: Option<f64>,
    /// First contentful paint.
    pub fcp: Option<f64>,
    /// The latest largest contentful paint candidate (`renderTime`, else `startTime`).
    pub lcp: Option<f64>,
    /// The navigation entry's `transferSize` (0 from the cache).
    pub transfer_size: Option<f64>,
    /// Whether the page loads the wasm shell (its HTML carries the shell's boot data).
    pub shell: bool,
    /// The shell's `rweb-interactive` mark.
    pub interactive: Option<f64>,
}

/// The script that reads [`Timing`], as JSON text.
const TIMING_SCRIPT: &str = r#"(() => {
  const n = performance.getEntriesByType('navigation')[0];
  const f = performance.getEntriesByName('first-contentful-paint')[0];
  const i = performance.getEntriesByName('rweb-interactive')[0];
  let lcp = null;
  try {
    const po = new PerformanceObserver(() => {});
    po.observe({ type: 'largest-contentful-paint', buffered: true });
    const r = po.takeRecords();
    po.disconnect();
    if (r.length) { const e = r[r.length - 1]; lcp = e.renderTime || e.startTime; }
  } catch (e) {}
  const num = (v) => (typeof v === 'number' ? v : null);
  return JSON.stringify({
    href: location.href,
    ready_state: document.readyState,
    content_type: document.contentType,
    nav_type: n ? n.type : '',
    protocol: n ? n.nextHopProtocol : '',
    time_origin: performance.timeOrigin,
    response_start: n ? num(n.responseStart) : null,
    dcl: n ? num(n.domContentLoadedEventStart) : null,
    fcp: f ? f.startTime : null,
    lcp: lcp,
    transfer_size: n ? num(n.transferSize) : null,
    shell: document.getElementById('rweb-boot') !== null,
    interactive: i ? i.startTime : null,
  });
})()"#;

/// Before a click on the node `key`: notes when the click comes and every change of the page's
/// DOM after it, scrolls the node into view, and answers its middle.
fn click_script(key: &str) -> String {
    format!(
        r#"(() => {{
  const w = (window.__rwebClick = {{ at: null, changed: null }});
  window.addEventListener('click', (e) => {{ w.at = e.timeStamp; }}, {{ capture: true, once: true }});
  new MutationObserver(() => {{ if (w.at !== null) w.changed = performance.now(); }})
    .observe(document.querySelector('main'),
      {{ subtree: true, childList: true, characterData: true, attributes: true }});
  const e = document.querySelector('[data-rweb-id=' + CSS.escape({}) + ']');
  if (e === null) return null;
  e.scrollIntoView({{ block: 'nearest', behavior: 'instant' }});
  const r = e.getBoundingClientRect();
  return [r.x + r.width / 2, r.y + r.height / 2];
}})()"#,
        json!(key)
    )
}

/// What came of it so far: when the click came, when the DOM changed last, and now.
const CLICKED: &str = "[__rwebClick.at, __rwebClick.changed, performance.now()]";

impl Timing {
    /// Reads the script's JSON answer.
    pub fn parse(text: &str) -> Result<Self> {
        let v: Value = serde_json::from_str(text)?;
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
        let n = |k: &str| v.get(k).and_then(Value::as_f64);
        Ok(Self {
            href: s("href"),
            ready_state: s("ready_state"),
            content_type: s("content_type"),
            nav_type: s("nav_type"),
            protocol: s("protocol"),
            time_origin: n("time_origin").ok_or(Error::new("no timeOrigin"))?,
            response_start: n("response_start"),
            dcl: n("dcl"),
            fcp: n("fcp"),
            lcp: n("lcp"),
            transfer_size: n("transfer_size"),
            shell: v.get("shell").and_then(Value::as_bool).unwrap_or(false),
            interactive: n("interactive"),
        })
    }

    /// Whether this is the loaded document at `url` (and not the one whose time origin is
    /// `previous`).
    pub fn loaded(&self, url: &str, previous: Option<f64>) -> bool {
        self.href == url && self.ready_state == "complete" && previous != Some(self.time_origin)
    }

    /// Whether both contentful paints are in.
    pub fn painted(&self) -> bool {
        self.fcp.is_some() && self.lcp.is_some()
    }

    /// Whether the page is interactive, or does not load the shell.
    pub fn settled(&self) -> bool {
        !self.shell || self.interactive.is_some()
    }
}

/// The `ws://` address in Chrome's `DevTools listening on ws://...` line.
pub fn parse_devtools_line(line: &str) -> Option<&str> {
    let url = line.strip_prefix("DevTools listening on ")?.trim();
    url.starts_with("ws://").then_some(url)
}

/// A running headless Chrome, attached to its page.
pub struct Chrome {
    child: ChildGuard,
    cdp: Cdp,
    session: String,
    /// When it was started, in milliseconds since the Unix epoch (the clock
    /// `performance.timeOrigin` is on).
    pub spawned_epoch_ms: f64,
}

impl Chrome {
    /// Starts `binary` headless on `profile` (a directory it owns), loading `url`, and attaches
    /// to its page. Gives up after `guard`.
    pub fn launch(binary: &Path, profile: &Path, url: &str, guard: Duration) -> Result<Self> {
        let deadline = Instant::now() + guard;
        let mut cmd = Command::new(binary);
        cmd.arg("--headless")
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg("--remote-debugging-port=0")
            .args([
                "--remote-debugging-address=127.0.0.1",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--disable-component-update",
                "--disable-default-apps",
                "--disable-extensions",
                "--disable-sync",
                "--disable-domain-reliability",
                "--disable-client-side-phishing-detection",
                "--disable-background-timer-throttling",
                "--disable-backgrounding-occluded-windows",
                "--disable-renderer-backgrounding",
                "--metrics-recording-only",
                "--no-pings",
                "--no-proxy-server",
                "--password-store=basic",
                "--use-mock-keychain",
                WINDOW,
                SCALE,
            ])
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let spawned_epoch_ms = epoch_ms();
        let mut child = ChildGuard::new(
            cmd.spawn()
                .map_err(|e| Error::new(format!("cannot start {}: {e}", binary.display())))?,
        );
        let err = child.child().stderr.take().ok_or(Error::new("no stderr"))?;
        let lines = timed_lines(err);
        let ws_url = loop {
            match next_line(&lines, deadline) {
                Ok(Some((_, line))) => {
                    if let Some(url) = parse_devtools_line(&line) {
                        break url.to_owned();
                    }
                }
                Ok(None) => return Err(Error::new("Chrome exited before DevTools listened")),
                Err(()) => return Err(Error::new("Chrome's DevTools did not listen in time")),
            }
        };
        // Chrome keeps writing to stderr; keep the pipe drained.
        std::thread::spawn(move || for _ in lines {});
        let mut cdp = Cdp::connect(&ws_url)?;
        let target = loop {
            let targets = cdp.call(None, "Target.getTargets", json!({}), deadline)?;
            let page = targets["targetInfos"].as_array().and_then(|all| {
                all.iter()
                    .find(|t| t["type"] == "page")
                    .and_then(|t| t["targetId"].as_str())
                    .map(str::to_owned)
            });
            match page {
                Some(id) => break id,
                None if Instant::now() < deadline => std::thread::sleep(POLL),
                None => return Err(Error::new("Chrome opened no page")),
            }
        };
        let attached = cdp.call(
            None,
            "Target.attachToTarget",
            json!({ "targetId": target, "flatten": true }),
            deadline,
        )?;
        let session = attached["sessionId"]
            .as_str()
            .ok_or(Error::new("no DevTools session"))?
            .to_owned();
        Ok(Self {
            child,
            cdp,
            session,
            spawned_epoch_ms,
        })
    }

    /// Chrome's product and version (`Browser.getVersion`).
    pub fn version(&mut self) -> Result<String> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let v = self
            .cdp
            .call(None, "Browser.getVersion", json!({}), deadline)?;
        Ok(v["product"].as_str().unwrap_or("unknown").to_owned())
    }

    /// Keeps the page's events whose method starts with `prefix` (`Network.`), to be taken.
    pub fn keep_events(&mut self, prefix: &str) {
        self.cdp.keep_events(prefix);
    }

    /// The events kept since the last call, and how many were dropped.
    pub fn take_events(&mut self) -> (Vec<Value>, usize) {
        self.cdp.take_events()
    }

    /// Calls `method` on the page's session.
    pub fn call(&mut self, method: &str, params: Value, deadline: Instant) -> Result<Value> {
        self.cdp.call(Some(&self.session), method, params, deadline)
    }

    /// The value of `expression` in the page (a promise is awaited), by value.
    pub fn evaluate(&mut self, expression: &str, deadline: Instant) -> Result<Value> {
        let v = self.call(
            "Runtime.evaluate",
            json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }),
            deadline,
        )?;
        if let Some(e) = v.get("exceptionDetails") {
            return Err(Error::new(format!("{expression}: {e}")));
        }
        Ok(v["result"]["value"].clone())
    }

    /// The page's timings now.
    pub fn timing(&mut self, deadline: Instant) -> Result<Timing> {
        let v = self.cdp.call(
            Some(&self.session),
            "Runtime.evaluate",
            json!({ "expression": TIMING_SCRIPT, "returnByValue": true }),
            deadline,
        )?;
        let text = v["result"]["value"]
            .as_str()
            .ok_or_else(|| Error::new(format!("the timing script answered {v}")))?;
        Timing::parse(text)
    }

    /// Waits until `guard` for the document at `url` (other than the one whose time origin is
    /// `previous`) to load, then up to [`PAINT_WAIT`] more for its first and largest
    /// contentful paints if they are not in yet, and on a page that loads the shell up to
    /// [`INTERACTIVE_WAIT`] for its `rweb-interactive` mark, and returns its timings (without
    /// what never came).
    pub fn wait_loaded(
        &mut self,
        url: &str,
        previous: Option<f64>,
        guard: Duration,
    ) -> Result<Timing> {
        let deadline = Instant::now() + guard;
        let mut last = None;
        let loaded = loop {
            // A page between documents has no context to evaluate in: that is "not yet".
            if let Ok(t) = self.timing(deadline) {
                if t.loaded(url, previous) {
                    break t;
                }
                last = Some(t);
            }
            if Instant::now() >= deadline {
                return Err(Error::new(format!(
                    "{url} did not load within {}s (last seen: {last:?})",
                    guard.as_secs()
                )));
            }
            std::thread::sleep(POLL);
        };
        let mut best = loaded;
        let paint_deadline = Instant::now() + PAINT_WAIT;
        let interactive_deadline = Instant::now() + INTERACTIVE_WAIT;
        let waiting = |t: &Timing, now: Instant| {
            (!t.painted() && now < paint_deadline) || (!t.settled() && now < interactive_deadline)
        };
        while waiting(&best, Instant::now()) {
            std::thread::sleep(POLL);
            if let Ok(t) = self.timing(deadline.max(interactive_deadline))
                && t.time_origin == best.time_origin
            {
                best = t;
            }
        }
        Ok(best)
    }

    /// Clicks the node `key` of the page with the mouse, on a page a round trip of `rtt` from
    /// its server: how long after the click the page's DOM changed last, once it has stayed as
    /// it is for [`CLICK_QUIET`] and three round trips.
    pub fn click_to_dom(&mut self, key: &str, rtt: Duration, guard: Duration) -> Result<Duration> {
        let deadline = Instant::now() + guard;
        let at = self.evaluate(&click_script(key), deadline)?;
        let (Some(x), Some(y)) = (at[0].as_f64(), at[1].as_f64()) else {
            return Err(Error::new(format!("the page has no node `{key}`")));
        };
        for kind in ["mousePressed", "mouseReleased"] {
            self.call(
                "Input.dispatchMouseEvent",
                json!({ "type": kind, "x": x, "y": y, "button": "left", "clickCount": 1 }),
                deadline,
            )?;
        }
        let quiet = (CLICK_QUIET + 3 * rtt).as_secs_f64() * 1000.0;
        loop {
            let v = self.evaluate(CLICKED, deadline)?;
            if let (Some(at), Some(changed), Some(now)) =
                (v[0].as_f64(), v[1].as_f64(), v[2].as_f64())
                && now - changed >= quiet
            {
                return Ok(Duration::from_secs_f64((changed - at).max(0.0) / 1000.0));
            }
            if Instant::now() >= deadline {
                return Err(Error::new(format!(
                    "a click on `{key}` changed nothing within {}s (saw {v})",
                    guard.as_secs()
                )));
            }
            std::thread::sleep(POLL);
        }
    }

    /// Navigates the page to `url`.
    pub fn navigate(&mut self, url: &str) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(30);
        let v = self.cdp.call(
            Some(&self.session),
            "Page.navigate",
            json!({ "url": url }),
            deadline,
        )?;
        match v.get("errorText").and_then(Value::as_str) {
            Some(e) if !e.is_empty() => Err(Error::new(format!("navigating to {url}: {e}"))),
            _ => Ok(()),
        }
    }

    /// Closes Chrome and waits for it to exit (so its profile is whole on disk).
    pub fn close(mut self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let _ = self.cdp.call(None, "Browser.close", json!({}), deadline);
        self.child.wait_for(Duration::from_secs(15));
    }
}

/// Now, in milliseconds since the Unix epoch.
fn epoch_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_devtools_line() {
        assert_eq!(
            parse_devtools_line("DevTools listening on ws://127.0.0.1:61234/devtools/browser/1-2"),
            Some("ws://127.0.0.1:61234/devtools/browser/1-2")
        );
        assert_eq!(parse_devtools_line("[1220/140000.1:ERROR:foo] bar"), None);
        assert_eq!(parse_devtools_line("DevTools listening on http://x"), None);
    }

    #[test]
    fn timings_parse_and_say_when_loaded() {
        let text = r#"{"href":"http://127.0.0.1:5/orders","ready_state":"complete","content_type":"text/html","nav_type":"navigate","protocol":"http/1.1","time_origin":1734000000000.5,"response_start":3.2,"dcl":9.1,"fcp":20.4,"lcp":20.4,"transfer_size":1500}"#;
        let t = Timing::parse(text).unwrap();
        assert_eq!(t.fcp, Some(20.4));
        assert_eq!(t.protocol, "http/1.1");
        assert!(t.loaded("http://127.0.0.1:5/orders", None));
        assert!(!t.loaded("http://127.0.0.1:5/orders/1", None));
        // The same document as before is not the new load.
        assert!(!t.loaded("http://127.0.0.1:5/orders", Some(1734000000000.5)));
        assert!(t.painted());
        // Loaded but not (yet) painted: an empty page never paints.
        let unpainted = Timing {
            fcp: None,
            lcp: None,
            ..t.clone()
        };
        assert!(unpainted.loaded("http://127.0.0.1:5/orders", None));
        assert!(!unpainted.painted());
        let loading = Timing {
            ready_state: "interactive".into(),
            ..t
        };
        assert!(!loading.loaded("http://127.0.0.1:5/orders", None));
        assert!(Timing::parse(r#"{"href":"x"}"#).is_err());
    }

    #[test]
    fn a_page_the_shell_runs_is_settled_once_interactive() {
        let base = r#""href":"x","time_origin":1.0"#;
        let plain = Timing::parse(&format!("{{{base}}}")).unwrap();
        assert!(!plain.shell);
        assert!(plain.settled());
        let waiting = Timing::parse(&format!(r#"{{{base},"shell":true}}"#)).unwrap();
        assert!(!waiting.settled());
        let ready =
            Timing::parse(&format!(r#"{{{base},"shell":true,"interactive":250.5}}"#)).unwrap();
        assert!(ready.settled());
        assert_eq!(ready.interactive, Some(250.5));
    }
}
