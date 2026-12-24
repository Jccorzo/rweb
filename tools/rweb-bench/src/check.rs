//! `--shell-check`: the wasm shell in a real browser. Starts the example server with the
//! shell (and the example's guest modules), loads the interactive page in headless Chrome with
//! a fresh profile, and checks what the shell's native tests cannot: the browser's parser,
//! WebAssembly, the worker, the DOM and the requests a cold load makes (Chrome's network log,
//! `Network.requestWillBeSent`); then the page of text, links and a picture, its links
//! followed, one of them to a page of the example's other module; then the page with a form, typed
//! into and submitted; then a page of what the browser carries out by itself ([`behaviours`]), and
//! one that shows a menu and a dialog over itself and has timers ([`overlays`]). Then the interactive pages driven by their server
//! ([`driven`]), a long answer of that server among it ([`turns`]), and a server whose guest loops
//! forever in a click.
//! Each check prints `ok` or why it failed; any failure fails the run. It writes nothing and
//! times nothing. Then the Zig guest example's server (`examples/zig-guest`): a page with no
//! first frame, whose guest was written in Zig against the guest contract alone. Last, a page
//! that a server written in TypeScript drives (`examples/node-pages`), and its articles and its 3D
//! page in words, which nothing runs ([`article`]).

mod article;
mod behaviours;
mod driven;
mod list;
mod overlays;
mod turns;

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use rweb_view::guest::section::Description;
use rweb_view::guest::{CONTRACT, encode_batch};
use rweb_view::style::element_props;
use rweb_view::{BatchKind, Desc, Limits, Producer};

use crate::chrome::Chrome;
use crate::error::{Error, Result};
use crate::process::TempDir;
use crate::server::Server;

/// The interactive page.
const PAGE: &str = "/orders/1/actions";
/// The page with a form.
const FORM: &str = "/orders/1/delivery";
/// The page of text, links and a picture.
const ABOUT: &str = "/orders/1/about";
/// The page with a long list.
const ARCHIVE: &str = "/archive";
/// A document page.
const DOCUMENT: &str = "/handbook";
/// How long one wait in the page may take, as a deadlock guard: the guest's time per call is one
/// second, so a stopped guest is seen well within it.
const WAIT: Duration = Duration::from_secs(20);

/// Notes what the page was like when its HTML was parsed, before any of its scripts' work
/// after that: the frame's root, the status text node, and whether the shell was interactive.
const AT_PARSE: &str = r#"document.addEventListener('DOMContentLoaded', () => {
  const status = document.querySelector('[data-rweb-id="status"]');
  window.__rwebCheck = {
    root: document.querySelector('main [data-rweb-node]'),
    statusText: status ? status.firstChild : null,
    text: (document.querySelector('main') || document.body).textContent,
    interactive: performance.getEntriesByName('rweb-interactive').length > 0,
  };
}, { once: true });"#;

/// On the form page, holds the shell's module, the guest's and the server's answer to the form
/// until the check lets each go (`__rwebHold.shell.go()`), so what is typed in between is typed
/// before the shell, before the guest and before the answer. `in` is set once what was held is
/// in and the page's work on it is done.
const HOLD: &str = r#"if (location.pathname.endsWith('/delivery')) {
  const gate = () => {
    const g = { in: false, asked: 0 };
    g.open = new Promise((resolve) => { g.go = resolve; });
    g.hold = (work) => {
      g.asked++;
      const held = g.open.then(work);
      held.then(() => setTimeout(() => { g.in = true; }));
      return held;
    };
    return g;
  };
  const hold = (window.__rwebHold = { shell: gate(), guest: gate(), answer: gate() });
  const { instantiateStreaming, compileStreaming } = WebAssembly;
  WebAssembly.instantiateStreaming = (...a) =>
    hold.shell.hold(() => instantiateStreaming.apply(WebAssembly, a));
  WebAssembly.compileStreaming = (...a) =>
    hold.guest.hold(() => compileStreaming.apply(WebAssembly, a));
  const fetch = window.fetch;
  window.fetch = (...a) => {
    const url = a[0] instanceof Request ? a[0].url : String(a[0]);
    const work = () => fetch.apply(window, a);
    return url.includes('/orders/save_delivery') ? hold.answer.hold(work) : work();
  };
  window.__rwebKey = (key) => document.querySelector(`[data-rweb-id="${key}"]`);
}"#;

/// True while the page shows the nodes the server wrote and no notice: the frame's root and the
/// status text node are the ones [`AT_PARSE`] noted.
const KEPT: &str = "document.querySelector('main [data-rweb-node]') === __rwebCheck.root \
                    && __rwebCheck.root.isConnected \
                    && document.querySelector('[data-rweb-id=\"status\"]').firstChild \
                       === __rwebCheck.statusText \
                    && document.querySelector('.rweb-notice') === null";

/// The Zig guest example's page.
const ZIG_PAGE: &str = "/counter";

/// The page of the TypeScript example with a counter and a form.
const NODE_PAGE: &str = "/basket";

/// The servers the checks start: the orders example's binary, the Zig guest example's, and the
/// TypeScript example's script.
pub struct Servers<'a> {
    /// The orders example.
    pub orders: &'a Path,
    /// The Zig guest example.
    pub zig: &'a Path,
    /// The TypeScript example.
    pub node: &'a Path,
}

/// One check's outcome.
struct Outcome {
    name: &'static str,
    failed: Option<String>,
}

/// Runs the checks; `Ok(false)` when one failed.
pub fn run(
    chrome: &Path,
    servers: Servers<'_>,
    shell_dir: &Path,
    guard: Duration,
    tmp: &TempDir,
) -> Result<bool> {
    let mut outcomes = Vec::new();
    {
        let server = Server::start(servers.orders, Some(shell_dir))?;
        let base = format!("http://{}", server.addr());
        let mut page = open(chrome, tmp, guard)?;
        outcomes.extend(example(&mut page, &base, guard));
        outcomes.extend(about(&mut page, &base, guard));
        outcomes.extend(list::list(&mut page, &base));
        outcomes.push(article::document(&mut page, &base, guard));
        page.close();
    }
    {
        // Its own server: the checks above cancelled the order, and a cancelled order takes no
        // delivery.
        let server = Server::start(servers.orders, Some(shell_dir))?;
        let base = format!("http://{}", server.addr());
        let mut page = open(chrome, tmp, guard)?;
        outcomes.extend(form(&mut page, &base));
        page.close();
    }
    {
        let server = Server::start(servers.orders, Some(shell_dir))?;
        let base = format!("http://{}", server.addr());
        let mut page = open(chrome, tmp, guard)?;
        outcomes.extend(behaviours::behaviours(&mut page, &base, guard, false));
        page.close();
        let mut page = open(chrome, tmp, guard)?;
        outcomes.extend(overlays::overlays(&mut page, &base, guard, false));
        page.close();
    }
    {
        let server = Server::start(servers.orders, None)?;
        let base = format!("http://{}", server.addr());
        let mut page = open(chrome, tmp, guard)?;
        outcomes.push(plain_form(&mut page, &base, guard));
        outcomes.push(plain_about(&mut page, &base, guard));
        outcomes.push(behaviours::plain(&mut page, &base, guard));
        outcomes.push(overlays::plain(&mut page, &base, guard));
        outcomes.push(list::plain(&mut page, &base));
        page.close();
    }
    {
        let server = Server::start_driving(servers.orders, Some(shell_dir))?;
        let base = format!("http://{}", server.addr());
        let mut page = open(chrome, tmp, guard)?;
        outcomes.extend(driven::driven(&mut page, &base));
        page.close();
        let mut page = open(chrome, tmp, guard)?;
        outcomes.extend(turns::turns(&mut page, &base));
        page.close();
        let mut page = open(chrome, tmp, guard)?;
        outcomes.extend(list::driven(&mut page, &base));
        page.close();
    }
    {
        // Its own server: every page it keeps is one of these checks'.
        let mut server = Server::start_counting(servers.orders, Some(shell_dir))?;
        let base = format!("http://{}", server.addr());
        let mut page = open(chrome, tmp, guard)?;
        outcomes.extend(driven::instances(&mut page, &base, &mut server));
        page.close();
    }
    {
        // Its own too, for the same reason.
        let mut server = Server::start_counting(servers.orders, Some(shell_dir))?;
        let base = format!("http://{}", server.addr());
        let mut page = open(chrome, tmp, guard)?;
        outcomes.extend(driven::changes(&mut page, &base, &mut server));
        page.close();
    }
    {
        // Its own server, as the form above has.
        let server = Server::start_driving(servers.orders, Some(shell_dir))?;
        let base = format!("http://{}", server.addr());
        let mut page = open(chrome, tmp, guard)?;
        outcomes.extend(driven::form(&mut page, &base));
        page.close();
    }
    {
        let server = Server::start_driving(servers.orders, Some(shell_dir))?;
        let base = format!("http://{}", server.addr());
        let mut page = open(chrome, tmp, guard)?;
        outcomes.extend(behaviours::behaviours(&mut page, &base, guard, true));
        page.close();
        let mut page = open(chrome, tmp, guard)?;
        outcomes.extend(overlays::overlays(&mut page, &base, guard, true));
        page.close();
    }
    {
        let module = tmp.child("looping-guest")?.join("guest.wasm");
        std::fs::write(&module, looping_guest(example_build(servers.orders)?))?;
        let server = Server::start_with(servers.orders, Some(shell_dir), Some(&module))?;
        let base = format!("http://{}", server.addr());
        let mut page = open(chrome, tmp, guard)?;
        outcomes.extend(looping(&mut page, &base, guard));
        page.close();
    }
    {
        let server = Server::start(servers.zig, Some(shell_dir))?;
        let base = format!("http://{}", server.addr());
        let mut page = open(chrome, tmp, guard)?;
        outcomes.extend(zig(&mut page, &base, guard));
        page.close();
    }
    {
        let server = Server::start_node(servers.node, shell_dir)?;
        let base = format!("http://{}", server.addr());
        let mut page = open(chrome, tmp, guard)?;
        outcomes.push(node(&mut page, &base, guard));
        outcomes.extend(article::article(&mut page, &base, guard));
        page.close();
    }
    let mut ok = true;
    for o in &outcomes {
        match &o.failed {
            None => println!("ok      {}", o.name),
            Some(why) => {
                ok = false;
                println!("FAILED  {}: {why}", o.name);
            }
        }
    }
    Ok(ok)
}

/// Chrome on a fresh profile, on a blank page, noting [`AT_PARSE`] on every document.
fn open(chrome: &Path, tmp: &TempDir, guard: Duration) -> Result<Chrome> {
    let profile = tmp.child("chrome-profile")?;
    let mut c = Chrome::launch(chrome, &profile, "about:blank", guard)?;
    c.call("Page.enable", json!({}), Instant::now() + guard)?;
    c.call(
        "Page.addScriptToEvaluateOnNewDocument",
        json!({ "source": AT_PARSE }),
        Instant::now() + guard,
    )?;
    Ok(c)
}

fn outcome(name: &'static str, r: Result<()>) -> Outcome {
    Outcome {
        name,
        failed: r.err().map(|e| e.to_string()),
    }
}

/// Fails with `what` unless `v` is `true`.
fn expect(v: &Value, what: impl FnOnce() -> String) -> Result<()> {
    if v == &Value::Bool(true) {
        Ok(())
    } else {
        Err(Error::new(format!("{} (saw {v})", what())))
    }
}

/// Waits until `expression` is `true` in the page.
fn wait_for(c: &mut Chrome, expression: &str) -> Result<()> {
    let deadline = Instant::now() + WAIT;
    loop {
        // The last question gets its answer too: what is said then is what the page is like.
        let v = c.evaluate(expression, deadline + WAIT)?;
        if v == Value::Bool(true) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(Error::new(format!(
                "deadlock guard: `{expression}` was not true within {}s",
                WAIT.as_secs()
            )));
        }
        std::thread::sleep(crate::chrome::POLL);
    }
}

/// Clicks the middle of the element `selector` (of its first line, for one that wraps) with
/// the mouse, as a person does, scrolled into view first.
fn click(c: &mut Chrome, selector: &str) -> Result<()> {
    let deadline = Instant::now() + WAIT;
    let at = c.evaluate(
        &format!(
            "(() => {{ const e = document.querySelector('{selector}'); \
             e.scrollIntoView({{ block: 'nearest', behavior: 'instant' }}); \
             const r = e.getClientRects()[0]; \
             return [r.x + r.width / 2, r.y + r.height / 2]; }})()"
        ),
        deadline,
    )?;
    let (x, y) = (at[0].as_f64().unwrap_or(0.0), at[1].as_f64().unwrap_or(0.0));
    for kind in ["mousePressed", "mouseReleased"] {
        c.call(
            "Input.dispatchMouseEvent",
            json!({ "type": kind, "x": x, "y": y, "button": "left", "clickCount": 1 }),
            deadline,
        )?;
    }
    Ok(())
}

/// The `http(s)` requests in `events` (`Network.requestWillBeSent`): their URLs and when they
/// started, in milliseconds since the Unix epoch. The browser's own request for a site icon,
/// made whenever it likes, is not the page's and is left out.
fn requests(events: &[Value]) -> Vec<(String, f64)> {
    events
        .iter()
        .filter(|e| e["method"] == "Network.requestWillBeSent")
        .filter_map(|e| {
            let p = &e["params"];
            let url = p["request"]["url"].as_str()?;
            let web = url.starts_with("http:") || url.starts_with("https:");
            (web && !url.ends_with("/favicon.ico")).then(|| {
                (
                    url.to_owned(),
                    p["wallTime"].as_f64().unwrap_or(0.0) * 1000.0,
                )
            })
        })
        .collect()
}

/// The requests of a load that just went interactive.
struct Cold {
    /// The page, then what its head names (the shell's files, and a guest module if it has
    /// one), each once.
    expected: Vec<String>,
    /// What was asked for, sorted.
    made: Vec<String>,
    /// What of it was asked for only once the loader (`boot.js`, which sets `rweb-loader`
    /// first) ran.
    late: Vec<String>,
}

/// Those of the load just made.
fn cold_requests(c: &mut Chrome) -> Result<Cold> {
    let d = Instant::now() + WAIT;
    let head = c.evaluate(
        "JSON.stringify({ page: location.href, \
           named: [...document.querySelectorAll('link[rel=preload], link[rel=modulepreload], \
                   script[src]')].map(e => e.href || e.src), \
           loader: performance.timeOrigin \
             + performance.getEntriesByName('rweb-loader')[0].startTime })",
        d,
    )?;
    let head: Value = serde_json::from_str(head.as_str().unwrap_or("{}"))?;
    let loader = head["loader"]
        .as_f64()
        .ok_or(Error::new("the loader set no `rweb-loader` mark"))?;
    let mut expected: Vec<String> = vec![head["page"].as_str().unwrap_or("").to_owned()];
    expected.extend(
        head["named"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned)),
    );
    let (events, dropped) = c.take_events();
    if dropped > 0 {
        return Err(Error::new(format!("{dropped} network events were dropped")));
    }
    let mut made = Vec::new();
    let mut late = Vec::new();
    for (url, at) in requests(&events) {
        if at >= loader {
            late.push(url.clone());
        }
        made.push(url);
    }
    made.sort();
    Ok(Cold {
        expected,
        made,
        late,
    })
}

/// The cold load just made asked for exactly the page, the guest module and the shell's files,
/// each once, each before the loader ran.
fn guest_requests(c: &mut Chrome) -> Result<()> {
    let mut cold = cold_requests(c)?;
    cold.expected.sort();
    if cold.made != cold.expected {
        return Err(Error::new(format!(
            "requests {:?}, expected {:?}",
            cold.made, cold.expected
        )));
    }
    if cold.late.is_empty() {
        Ok(())
    } else {
        Err(Error::new(format!(
            "started after the loader ran: {:?}",
            cold.late
        )))
    }
}

/// Presses `key` (`"Enter"` or `" "`) on the focused element: down, `repeats` held repeats,
/// up.
fn press(c: &mut Chrome, key: &str, repeats: usize) -> Result<()> {
    let deadline = Instant::now() + WAIT;
    let (code, vk, text) = match key {
        "Enter" => ("Enter", 13, "\r"),
        _ => ("Space", 32, " "),
    };
    let event = |kind: &str, repeat: bool| {
        json!({
            "type": kind, "key": key, "code": code, "text": if kind == "keyUp" { "" } else { text },
            "windowsVirtualKeyCode": vk, "nativeVirtualKeyCode": vk, "autoRepeat": repeat,
        })
    };
    c.call("Input.dispatchKeyEvent", event("keyDown", false), deadline)?;
    for _ in 0..repeats {
        c.call("Input.dispatchKeyEvent", event("keyDown", true), deadline)?;
    }
    c.call("Input.dispatchKeyEvent", event("keyUp", false), deadline)?;
    Ok(())
}

/// Enter, then Space, each held for two repeats, on the focused Refresh button, then a mouse
/// click on Cancel: the guest makes one `load_order` call per key and none per repeat. The
/// shell hands the guest its events in order and the guest's requests go out in order, so
/// once Cancel's `cancel_order` request is in the network log, every request the keys made
/// is too.
fn keyboard(c: &mut Chrome) -> Result<()> {
    let d = Instant::now() + WAIT;
    expect(
        &c.evaluate(
            "(() => { const b = document.querySelector('[data-rweb-id=\"refresh\"]'); \
             b.focus(); return document.activeElement === b; })()",
            d,
        )?,
        || "the button does not take the focus".into(),
    )?;
    c.take_events();
    press(c, "Enter", 2)?;
    press(c, " ", 2)?;
    click(c, "[data-rweb-id=\"cancel\"]")?;
    let mut made = Vec::new();
    let deadline = Instant::now() + WAIT;
    loop {
        c.evaluate("1", deadline)?;
        made.extend(requests(&c.take_events().0));
        if made
            .iter()
            .any(|(u, _)| u.contains("/_rweb/rpc/orders/cancel_order"))
        {
            break;
        }
        if Instant::now() >= deadline {
            return Err(Error::new("deadlock guard: Cancel's click made no request"));
        }
        std::thread::sleep(crate::chrome::POLL);
    }
    let loads = made
        .iter()
        .filter(|(u, _)| u.contains("/_rweb/rpc/orders/load_order"))
        .count();
    if loads == 2 {
        Ok(())
    } else {
        Err(Error::new(format!(
            "Enter and Space made {loads} server function calls, not 2"
        )))
    }
}

fn load(c: &mut Chrome, url: &str, guard: Duration) -> Result<()> {
    c.navigate(url)?;
    c.wait_loaded(url, None, guard).map(drop)
}

/// The example's interactive page and a document page.
fn example(c: &mut Chrome, base: &str, guard: Duration) -> Vec<Outcome> {
    let mut out = Vec::new();
    let network = c
        .call("Network.enable", json!({}), Instant::now() + WAIT)
        .map(|_| c.keep_events("Network."));
    let loaded = network.and_then(|()| load(c, &format!("{base}{PAGE}"), guard));
    let loaded_ok = loaded.is_ok();
    out.push(outcome("the interactive page loads", loaded));
    if !loaded_ok {
        return out;
    }
    let d = Instant::now() + WAIT;
    out.push(outcome(
        "its first frame is in the HTML, before the guest runs",
        (|| {
            expect(
                &c.evaluate(
                    "__rwebCheck.root !== null && __rwebCheck.text.includes('Order #1') \
                     && !__rwebCheck.interactive",
                    d,
                )?,
                || "no frame at parse time, or the shell was already interactive".into(),
            )
        })(),
    ));
    let interactive = wait_for(
        c,
        "performance.getEntriesByName('rweb-interactive').length > 0",
    );
    let interactive_ok = interactive.is_ok();
    out.push(outcome("the guest takes the page over", interactive));
    if !interactive_ok {
        return out;
    }
    out.push(outcome(
        "a cold load requests the HTML, the module and the head's shell files, each once, \
         all before the loader runs",
        guest_requests(c),
    ));
    out.push(outcome(
        "the takeover keeps the server's nodes and shows no notice",
        (|| {
            expect(&c.evaluate(KEPT, Instant::now() + WAIT)?, || {
                "the frame was rebuilt, or a notice shows".into()
            })
        })(),
    ));
    out.push(outcome(
        "a click calls the server function and its answer changes the text in place",
        (|| {
            click(c, "[data-rweb-id=\"refresh\"]")?;
            wait_for(
                c,
                "document.querySelector('[data-rweb-id=\"status\"]').textContent \
                 .startsWith('Ada: ')",
            )?;
            expect(
                &c.evaluate(
                    "__rwebCheck.statusText.isConnected \
                     && document.querySelector('[data-rweb-id=\"status\"]').firstChild \
                        === __rwebCheck.statusText \
                     && performance.getEntriesByType('resource') \
                        .some(e => e.name.includes('/_rweb/rpc/orders/load_order'))",
                    Instant::now() + WAIT,
                )?,
                || "the text node was replaced, or no server function call was made".into(),
            )
        })(),
    ));
    out.push(outcome(
        "Enter and Space on a focused button act as a click, once each, a held key not again",
        keyboard(c),
    ));
    out.push(outcome(
        "a document page loads no script",
        (|| {
            load(c, &format!("{base}{DOCUMENT}"), guard)?;
            expect(
                &c.evaluate("document.scripts.length === 0", Instant::now() + WAIT)?,
                || "it has a script".into(),
            )
        })(),
    ));
    out
}

/// Whether the picture of [`ABOUT`] is there in full, in the box the page says.
const PICTURE_SHOWN: &str = "(() => { \
    const i = document.querySelector('[data-rweb-id=\"picture\"]'); \
    const r = i.getBoundingClientRect(); \
    return i.complete && i.naturalWidth === 240 && r.width === 240 && r.height === 150; })()";

/// Follows the link `key` of the page shown with a click and waits until `path` is the page's
/// address and it has a heading.
fn follow(c: &mut Chrome, key: &str, path: &str) -> Result<()> {
    let before = driven::document(c)?;
    click(c, &format!("[data-rweb-id=\"{key}\"]"))?;
    driven::next_document(
        c,
        before,
        &format!(
            "location.pathname === '{path}' && document.readyState === 'complete' \
             && document.querySelector('main') !== null"
        ),
    )
}

/// On [`ABOUT`], just loaded: clicks the link in its clickable box, which is the browser's to
/// follow, then the box, which is all the page hears of.
fn link_is_the_browser_s(c: &mut Chrome) -> Result<()> {
    // The check is asked last, so what the page did with the click is seen; then it
    // keeps the browser on the page.
    c.evaluate(
        "window.addEventListener('click', (e) => { \
         window.__rwebLink = !e.defaultPrevented; e.preventDefault(); }, { once: true })",
        Instant::now() + WAIT,
    )?;
    click(c, "[data-rweb-id=\"order\"]")?;
    wait_for(c, "window.__rwebLink === true")?;
    // Clicks reach the page in order: had it heard of the first, this is the second.
    c.evaluate(
        "document.querySelector('[data-rweb-id=\"note\"]').click()",
        Instant::now() + WAIT,
    )?;
    wait_for(c, &format!("{} !== 'Opened 0 times.'", text_of("opened")))?;
    expect(
        &c.evaluate(
            &format!("{} === 'Opened 1 times.'", text_of("opened")),
            Instant::now() + WAIT,
        )?,
        || "the page heard of the link".into(),
    )
}

/// The example's page of text, links and a picture, run by its guest: what the browser does
/// with the elements by itself, and that the page's code hears of none of it.
fn about(c: &mut Chrome, base: &str, guard: Duration) -> Vec<Outcome> {
    let mut out = Vec::new();
    let url = format!("{base}{ABOUT}");
    let open = |c: &mut Chrome| -> Result<()> {
        load(c, &url, guard)?;
        wait_for(
            c,
            "performance.getEntriesByName('rweb-interactive').length > 0",
        )
    };
    let opened = open(c).and_then(|()| {
        expect(
            &c.evaluate(
                "document.querySelector('main [data-rweb-node]') === __rwebCheck.root \
                 && document.querySelector('.rweb-notice') === null \
                 && ['h1', 'h2', 'p', 'strong', 'em', 'code', 'a', 'img'] \
                    .every(t => document.querySelector(`main ${t}[data-rweb-node]`) !== null)",
                Instant::now() + WAIT,
            )?,
            || "the frame was rebuilt, or an element is missing".into(),
        )
    });
    let opened_ok = opened.is_ok();
    out.push(outcome(
        "a page of text, links and a picture is taken over as the server wrote it",
        opened,
    ));
    if !opened_ok {
        return out;
    }
    out.push(outcome(
        "its picture shows in the box the page says, and one that fails keeps that box",
        (|| {
            wait_for(c, PICTURE_SHOWN)?;
            c.evaluate(
                "(() => { const i = document.querySelector('[data-rweb-id=\"picture\"]'); \
                 i.addEventListener('error', () => { window.__rwebFailed = true; }); \
                 i.src = '/images/none.png'; })()",
                Instant::now() + WAIT,
            )?;
            wait_for(c, "window.__rwebFailed === true")?;
            expect(
                &c.evaluate(
                    "(() => { const r = document.querySelector('[data-rweb-id=\"picture\"]') \
                     .getBoundingClientRect(); return r.width === 240 && r.height === 150; })()",
                    Instant::now() + WAIT,
                )?,
                || "its box changed".into(),
            )
        })(),
    ));
    out.push(outcome(
        "a click on a link in a clickable box is the browser's, and the page hears nothing",
        link_is_the_browser_s(c),
    ));
    out.push(outcome(
        "a link in a paragraph and a card that is a link are followed",
        (|| {
            follow(c, "handbook", DOCUMENT)?;
            open(c)?;
            follow(c, "card", FORM)
        })(),
    ));
    out.push(outcome(
        "a link to a page of another guest module loads that one, which runs the page, and back",
        open(c).and_then(|()| to_the_other_module(c)),
    ));
    out
}

/// The address of the guest module the page shown names in its head, which a guest runs.
fn module_named(c: &mut Chrome) -> Result<String> {
    let named = c.evaluate(
        "document.querySelector('link[rel=preload][href*=\"/_rweb/guest/\"]').href",
        Instant::now() + WAIT,
    )?;
    let named = named.as_str().map(str::to_owned);
    named.ok_or(Error::new("the page names no guest module"))
}

/// On [`ABOUT`], run by its guest: follows the card to [`FORM`], which is in the example's other
/// module, and goes back. Following it asks for that module, once, and not for the first again;
/// its guest takes the page over; and the server answers what the page calls it with, as a page of
/// that module.
fn to_the_other_module(c: &mut Chrome) -> Result<()> {
    let interactive = "performance.getEntriesByName('rweb-interactive').length > 0";
    let first = module_named(c)?;
    c.take_events();
    follow(c, "card", FORM)?;
    wait_for(c, interactive)?;
    let second = module_named(c)?;
    if first == second {
        return Err(Error::new(format!("both pages are of {first}")));
    }
    let (events, dropped) = c.take_events();
    let mut asked: Vec<String> = requests(&events).into_iter().map(|(url, _)| url).collect();
    asked.retain(|url| url.contains("/_rweb/guest/"));
    if dropped > 0 || asked != [second.as_str()] {
        return Err(Error::new(format!(
            "modules asked for: {asked:?} ({dropped} events dropped), not {second} alone"
        )));
    }
    click(c, "[data-rweb-id=\"save\"]")?;
    let problems = "Say who receives the order. Choose a delivery window.";
    wait_for(c, &format!("{} === '{problems}'", text_of("outcome")))?;
    driven::back(
        c,
        &format!("location.pathname === '{ABOUT}' && {interactive}"),
    )?;
    click(c, "[data-rweb-id=\"note\"]")?;
    wait_for(c, &format!("{} === 'Opened 1 times.'", text_of("opened")))?;
    expect(
        &c.evaluate(
            "document.querySelector('.rweb-notice') === null",
            Instant::now() + WAIT,
        )?,
        || "a notice shows".into(),
    )
}

/// The page of text, links and a picture of a server without the shell's files, so without
/// scripts.
fn plain_about(c: &mut Chrome, base: &str, guard: Duration) -> Outcome {
    outcome(
        "without scripts the text and the picture show, and the links are followed",
        (|| {
            let url = format!("{base}{ABOUT}");
            load(c, &url, guard)?;
            expect(
                &c.evaluate("document.scripts.length === 0", Instant::now() + WAIT)?,
                || "it has a script".into(),
            )?;
            wait_for(c, PICTURE_SHOWN)?;
            follow(c, "handbook", DOCUMENT)?;
            load(c, &url, guard)?;
            follow(c, "card", FORM)
        })(),
    )
}

/// Types `text` on the focused element, one key at a time.
fn type_text(c: &mut Chrome, text: &str) -> Result<()> {
    let deadline = Instant::now() + WAIT;
    for ch in text.chars() {
        let ch = ch.to_string();
        for (kind, text) in [("keyDown", ch.as_str()), ("keyUp", "")] {
            c.call(
                "Input.dispatchKeyEvent",
                json!({ "type": kind, "key": ch, "text": text }),
                deadline,
            )?;
        }
    }
    Ok(())
}

/// Fails unless the text input `key` holds exactly `text`, with the focus and the caret at its
/// end.
fn typed(c: &mut Chrome, key: &str, text: &str) -> Result<()> {
    let seen = c.evaluate(
        &format!(
            "(() => {{ const e = __rwebKey('{key}'); return JSON.stringify([e.value, \
             document.activeElement === e, e.selectionStart === e.value.length]); }})()"
        ),
        Instant::now() + WAIT,
    )?;
    let expected = json!([text, true, true]);
    if serde_json::from_str::<Value>(seen.as_str().unwrap_or("null"))? == expected {
        Ok(())
    } else {
        Err(Error::new(format!(
            "`{key}` (its text, the focus, the caret at its end) is {seen}, not {expected}"
        )))
    }
}

/// Waits until the form's outcome text is `text`; a failure says what it is.
fn outcome_text(c: &mut Chrome, text: &str) -> Result<()> {
    let read = "__rwebKey('outcome').textContent";
    wait_for(c, &format!("{read} === '{text}'")).map_err(|e| {
        let seen = c.evaluate(read, Instant::now() + WAIT);
        Error::new(format!("{e}; it says {seen:?}"))
    })
}

/// The example's form page: typed into with the keyboard before the shell is in, before the
/// guest runs and while the server's answer is held; submitted with Enter and with the button.
fn form(c: &mut Chrome, base: &str) -> Vec<Outcome> {
    let mut out = Vec::new();
    let url = format!("{base}{FORM}");
    // The page is ready to type into while its shell is held, so before it is interactive.
    let loaded = c
        .call(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": HOLD }),
            Instant::now() + WAIT,
        )
        .and_then(|_| c.navigate(&url))
        .and_then(|()| {
            wait_for(
                c,
                "typeof __rwebHold !== 'undefined' && __rwebHold.shell.asked === 1 \
                 && document.readyState === 'complete'",
            )
        });
    let loaded_ok = loaded.is_ok();
    out.push(outcome("the form page loads", loaded));
    if !loaded_ok {
        return out;
    }
    let taken = (|| {
        click(c, "[data-rweb-id=\"recipient\"]")?;
        type_text(c, "Ada")?;
        c.evaluate("__rwebHold.shell.go()", Instant::now() + WAIT)?;
        wait_for(c, "__rwebHold.shell.in")?;
        typed(c, "recipient", "Ada")?;
        type_text(c, " Love")?;
        typed(c, "recipient", "Ada Love")?;
        c.evaluate("__rwebHold.guest.go()", Instant::now() + WAIT)?;
        wait_for(
            c,
            "performance.getEntriesByName('rweb-interactive').length > 0",
        )?;
        typed(c, "recipient", "Ada Love")?;
        type_text(c, "lace")?;
        typed(c, "recipient", "Ada Lovelace")?;
        expect(
            &c.evaluate(
                "document.querySelector('main [data-rweb-node]') === __rwebCheck.root \
                 && document.querySelector('.rweb-notice') === null",
                Instant::now() + WAIT,
            )?,
            || "the frame was rebuilt, or a notice shows".into(),
        )
    })();
    let taken_ok = taken.is_ok();
    out.push(outcome(
        "text typed before the shell, before the guest and after it stays as typed",
        taken,
    ));
    if !taken_ok {
        return out;
    }
    out.push(outcome(
        "what is written into an untouched input's element does not show by itself",
        (|| {
            expect(
                &c.evaluate(
                    "(() => { const e = __rwebKey('note'); e.defaultValue = 'x'; \
                     const shown = e.value; e.defaultValue = ''; return shown === ''; })()",
                    Instant::now() + WAIT,
                )?,
                || "it shows".into(),
            )
        })(),
    ));
    out.push(outcome(
        "Enter submits once; the button is busy and typing goes on until the server's answer, \
         which says what is missing",
        (|| {
            press(c, "Enter", 1)?;
            wait_for(
                c,
                "__rwebHold.answer.asked === 1 && __rwebKey('save').disabled \
                 && __rwebKey('save').getAttribute('aria-busy') === 'true'",
            )?;
            type_text(c, ", Countess")?;
            press(c, "Enter", 0)?;
            click(c, "[data-rweb-id=\"save\"]")?;
            click(c, "[data-rweb-id=\"recipient\"]")?;
            caret_to_end(c)?;
            typed(c, "recipient", "Ada Lovelace, Countess")?;
            c.evaluate("__rwebHold.answer.go()", Instant::now() + WAIT)?;
            outcome_text(c, "Choose a delivery window.")?;
            typed(c, "recipient", "Ada Lovelace, Countess")?;
            expect(
                &c.evaluate(
                    "__rwebHold.answer.asked === 1 && !__rwebKey('save').disabled",
                    Instant::now() + WAIT,
                )?,
                || "a pending button submitted, or it is still busy".into(),
            )
        })(),
    ));
    out.push(outcome(
        "text composed with an input method is in the input once",
        (|| {
            let d = Instant::now() + WAIT;
            for text in ["n", "ni"] {
                c.call(
                    "Input.imeSetComposition",
                    json!({ "text": text, "selectionStart": text.len(), "selectionEnd": text.len() }),
                    d,
                )?;
            }
            c.call("Input.insertText", json!({ "text": "に" }), d)?;
            typed(c, "recipient", "Ada Lovelace, Countessに")
        })(),
    ));
    out.push(outcome(
        "the form saves with a choice, a check and a note; the page is not left",
        (|| {
            click(c, "[data-rweb-id=\"window\"] label")?;
            click(c, "[data-rweb-id=\"gift\"]")?;
            click(c, "[data-rweb-id=\"note\"]")?;
            type_text(c, "Ring twice.")?;
            press(c, "Enter", 0)?;
            type_text(c, "Thanks.")?;
            click(c, "[data-rweb-id=\"save\"]")?;
            outcome_text(c, "Saved.")?;
            expect(
                &c.evaluate(
                    "__rwebHold.answer.asked === 2 \
                     && __rwebKey('window').querySelector('input').checked \
                     && __rwebKey('gift').querySelector('input').checked \
                     && __rwebKey('note').value === 'Ring twice.\\nThanks.' \
                     && __rwebKey('recipient').value === 'Ada Lovelace, Countessに' \
                     && __rwebCheck.root.isConnected",
                    Instant::now() + WAIT,
                )?,
                || "the controls are not as the user left them, or the page was left".into(),
            )
        })(),
    ));
    out
}

/// The form page of a server without the shell's files, so without scripts.
fn plain_form(c: &mut Chrome, base: &str, guard: Duration) -> Outcome {
    outcome(
        "without scripts the form shows, takes text, and submitting it does nothing",
        (|| {
            load(c, &format!("{base}{FORM}"), guard)?;
            c.call("Network.enable", json!({}), Instant::now() + WAIT)?;
            c.keep_events("Network.");
            click(c, "[data-rweb-id=\"recipient\"]")?;
            type_text(c, "Ada")?;
            press(c, "Enter", 0)?;
            click(c, "[data-rweb-id=\"save\"]")?;
            // A page that is loaded again, or left, loses the text and what was noted of it.
            expect(
                &c.evaluate(
                    "document.querySelector('script[src]') === null \
                     && document.querySelector('[data-rweb-id=\"recipient\"]').value === 'Ada' \
                     && __rwebCheck.root.isConnected",
                    Instant::now() + WAIT,
                )?,
                || "a script is there, the page was left, or the text is gone".into(),
            )?;
            let made = requests(&c.take_events().0);
            if made.is_empty() {
                Ok(())
            } else {
                Err(Error::new(format!("it made requests: {made:?}")))
            }
        })(),
    )
}

/// Puts the caret at the end of the focused input.
fn caret_to_end(c: &mut Chrome) -> Result<()> {
    c.evaluate(
        "(() => { const e = document.activeElement; \
         e.setSelectionRange(e.value.length, e.value.length); })()",
        Instant::now() + WAIT,
    )
    .map(drop)
}

/// A guest that draws one button and loops forever when it is clicked.
fn looping(c: &mut Chrome, base: &str, guard: Duration) -> Vec<Outcome> {
    let mut out = Vec::new();
    let r = load(c, &format!("{base}{PAGE}"), guard).and_then(|()| {
        wait_for(
            c,
            "performance.getEntriesByName('rweb-interactive').length > 0 \
             && document.querySelector('[data-rweb-id=\"loop\"]') !== null",
        )
    });
    let ok = r.is_ok();
    out.push(outcome("a looping guest's page is taken over", r));
    if !ok {
        return out;
    }
    out.push(outcome(
        "a click that never returns stops the guest; its frame stays and the page answers",
        (|| {
            click(c, "[data-rweb-id=\"loop\"]")?;
            wait_for(
                c,
                "(document.querySelector('.rweb-notice') || {}).textContent \
                 ?.includes('stopped') === true",
            )?;
            // The page answers: a script runs, the frame is still there, and another click is
            // taken without effect.
            click(c, "[data-rweb-id=\"loop\"]")?;
            expect(
                &c.evaluate(
                    "document.querySelector('[data-rweb-id=\"loop\"]').textContent === 'Loop' \
                     && document.querySelectorAll('.rweb-notice').length === 1",
                    Instant::now() + WAIT,
                )?,
                || "the frame or the notice is not as it was".into(),
            )
        })(),
    ));
    out
}

/// The text of the element keyed `key`, as a JavaScript expression.
fn text_of(key: &str) -> String {
    format!("document.querySelector('[data-rweb-id=\"{key}\"]')?.textContent")
}

/// The TypeScript example's page, whose logic runs in Node: it goes live in the nodes that server
/// wrote, a click counts, and its form takes what is typed and is empty again.
fn node(c: &mut Chrome, base: &str, guard: Duration) -> Outcome {
    let checked = (|| {
        load(c, &format!("{base}{NODE_PAGE}"), guard)?;
        wait_for(
            c,
            "performance.getEntriesByName('rweb-interactive').length > 0",
        )?;
        click(c, "[data-rweb-id=\"add-one\"]")?;
        wait_for(c, &format!("{} === 'Clicked 1 times'", text_of("count")))?;
        click(c, "[data-rweb-id=\"name\"]")?;
        type_text(c, "Milk")?;
        click(c, "[data-rweb-id=\"add-item\"]")?;
        wait_for(
            c,
            &format!(
                "{} === 'ApplesRemoveBreadRemoveMilkRemove' \
                 && document.querySelector('[data-rweb-id=\"name\"]').value === ''",
                text_of("items")
            ),
        )?;
        expect(
            &c.evaluate(
                "document.querySelector('main [data-rweb-node]') === __rwebCheck.root \
                 && __rwebCheck.root.isConnected \
                 && document.querySelector('.rweb-notice') === null",
                Instant::now() + WAIT,
            )?,
            || "the server's nodes are gone, or there is a notice".into(),
        )
    })();
    outcome(
        "a page driven by a server in TypeScript counts a click and takes a submitted form",
        checked,
    )
}

/// The Zig guest example's page: no first frame in its HTML; the guest draws it, and its
/// clicks, store and keyed rows work in the DOM.
fn zig(c: &mut Chrome, base: &str, guard: Duration) -> Vec<Outcome> {
    let mut out = Vec::new();
    let loaded = load(c, &format!("{base}{ZIG_PAGE}"), guard);
    let loaded_ok = loaded.is_ok();
    out.push(outcome("the Zig page loads", loaded));
    if !loaded_ok {
        return out;
    }
    out.push(outcome(
        "its HTML loads the shell and has no first frame",
        (|| {
            expect(
                &c.evaluate(
                    "__rwebCheck.root === null && !__rwebCheck.interactive \
                     && document.getElementById('rweb-boot') !== null \
                     && !('frame' in JSON.parse(document.getElementById('rweb-boot').textContent))",
                    Instant::now() + WAIT,
                )?,
                || "a frame at parse time, or no boot data".into(),
            )
        })(),
    ));
    let drawn = wait_for(
        c,
        &format!(
            "performance.getEntriesByName('rweb-interactive').length > 0 \
             && {} === 'Count: 0'",
            text_of("count")
        ),
    );
    let drawn_ok = drawn.is_ok();
    out.push(outcome("the Zig guest draws the page", drawn));
    if !drawn_ok {
        return out;
    }
    out.push(outcome(
        "clicks count up and reset, and the store keeps the count",
        (|| {
            click(c, "[data-rweb-id=\"increment\"]")?;
            wait_for(c, &format!("{} === 'Count: 1'", text_of("count")))?;
            click(c, "[data-rweb-id=\"increment\"]")?;
            wait_for(
                c,
                &format!(
                    "{} === 'Count: 2' && {} === \"Kept in this origin's store.\"",
                    text_of("count"),
                    text_of("store")
                ),
            )?;
            click(c, "[data-rweb-id=\"reset\"]")?;
            wait_for(
                c,
                &format!(
                    "{} === 'Count: 0' && {} === \"Kept in this origin's store.\"",
                    text_of("count"),
                    text_of("store")
                ),
            )
        })(),
    ));
    out.push(outcome(
        "rows are added, moved up and removed, each row the same DOM node throughout",
        (|| {
            for n in 1..=3 {
                click(c, "[data-rweb-id=\"add\"]")?;
                wait_for(
                    c,
                    &format!("document.querySelector('[data-rweb-id=\"row-{n}\"]') !== null"),
                )?;
            }
            c.evaluate(
                "window.__rwebRow3 = document.querySelector('[data-rweb-id=\"row-3\"]'); true",
                Instant::now() + WAIT,
            )?;
            click(c, "[data-rweb-id=\"up-3\"]")?;
            let rows = "Array.from(document.querySelector('[data-rweb-id=\"rows\"]').children)\
                        .map(e => e.dataset.rwebId).join(' ')";
            wait_for(c, &format!("{rows} === 'row-1 row-3 row-2'"))?;
            click(c, "[data-rweb-id=\"remove-1\"]")?;
            wait_for(c, &format!("{rows} === 'row-3 row-2'"))?;
            expect(
                &c.evaluate(
                    "document.querySelector('[data-rweb-id=\"row-3\"]') === window.__rwebRow3 \
                     && document.querySelector('.rweb-notice') === null",
                    Instant::now() + WAIT,
                )?,
                || "the moved row is a new node, or a notice shows".into(),
            )
        })(),
    ));
    out
}

/// The build identity the example's guest modules carry (read from one of those beside the
/// server's binary, where the server finds them): the example's server offers only a module that
/// carries it.
fn example_build(server: &Path) -> Result<Option<Vec<u8>>> {
    let module = server
        .parent()
        .and_then(Path::parent)
        .map(|target| target.join("wasm32-unknown-unknown/guest/rweb_example_orders_guest.wasm"))
        .ok_or(Error::new("the server binary has no target folder"))?;
    let bytes = std::fs::read(&module)
        .map_err(|e| Error::new(format!("cannot read {}: {e}", module.display())))?;
    let description = rweb_view::guest::section::find(&bytes)
        .ok()
        .flatten()
        .and_then(|payload| Description::decode(payload).ok())
        .ok_or(Error::new(format!(
            "{} has no readable self-description",
            module.display()
        )))?;
    Ok(description.build)
}

/// The module of a guest serving all of the example's interactive pages that draws a button saying
/// "Loop" and, on any input after its start, loops forever, belonging to the app build `build`.
/// Written out here as WebAssembly's binary format, so the check needs no compiler for it.
pub fn looping_guest(build: Option<Vec<u8>>) -> Vec<u8> {
    let mut snapshot = Vec::new();
    let frame = Producer::new(Limits::DEFAULT)
        .render(&Desc::boxed(
            element_props("div", &[] as &[&str], Some("loop"), Some("Loop"), true),
            vec![Desc::text("Loop")],
        ))
        .map(|f| f.encode())
        .unwrap_or_default();
    encode_batch(&mut snapshot, BatchKind::Snapshot, &frame);

    let i32_ = 0x7f;
    let mut m = b"\0asm\x01\0\0\0".to_vec();
    // Types: output (i32 i32) -> (), alloc (i32) -> i32, start and input (i32 i32) -> i32.
    section(&mut m, 1, &{
        let mut s = vec![3];
        s.extend([0x60, 2, i32_, i32_, 0]);
        s.extend([0x60, 1, i32_, 1, i32_]);
        s.extend([0x60, 2, i32_, i32_, 1, i32_]);
        s
    });
    section(&mut m, 2, &{
        let mut s = vec![1];
        name(&mut s, "rweb");
        name(&mut s, "output");
        s.extend([0, 0]);
        s
    });
    section(&mut m, 3, &[3, 1, 2, 2]);
    section(&mut m, 5, &[1, 0, 1]);
    section(&mut m, 7, &{
        let mut s = vec![4];
        for (n, kind, index) in [
            ("memory", 2, 0),
            ("rweb_alloc", 0, 1),
            ("rweb_start", 0, 2),
            ("rweb_input", 0, 3),
        ] {
            name(&mut s, n);
            s.extend([kind, index]);
        }
        s
    });
    let len = leb(snapshot.len());
    let bodies: [Vec<u8>; 3] = [
        // i32.const 1024
        vec![0, 0x41, 0x80, 0x08, 0x0b],
        // output(0, len); 0
        [&[0, 0x41, 0, 0x41][..], &len, &[0x10, 0, 0x41, 0, 0x0b]].concat(),
        // loop br 0 end; 0
        vec![0, 0x03, 0x40, 0x0c, 0, 0x0b, 0x41, 0, 0x0b],
    ];
    section(&mut m, 10, &{
        let mut s = vec![3];
        for b in bodies {
            s.extend(leb(b.len()));
            s.extend(b);
        }
        s
    });
    section(&mut m, 11, &{
        let mut s = vec![1, 0, 0x41, 0, 0x0b];
        s.extend(leb(snapshot.len()));
        s.extend(&snapshot);
        s
    });
    let description = Description {
        contract: CONTRACT,
        level: Some(rweb_view::vocab::LEVEL),
        routes: vec![
            "/orders/{id}/actions".to_owned(),
            "/orders/{id}/delivery".to_owned(),
            "/orders/{id}/about".to_owned(),
            "/orders/{id}/items".to_owned(),
            "/orders/{id}/shipping".to_owned(),
            ARCHIVE.to_owned(),
        ],
        build,
    };
    section(&mut m, 0, &{
        let mut s = Vec::new();
        name(&mut s, rweb_view::guest::section::NAME);
        s.extend(description.encode());
        s
    });
    m
}

fn leb(mut v: usize) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return out;
        }
        out.push(b | 0x80);
    }
}

fn name(out: &mut Vec<u8>, n: &str) {
    out.extend(leb(n.len()));
    out.extend(n.as_bytes());
}

fn section(out: &mut Vec<u8>, id: u8, body: &[u8]) {
    out.push(id);
    out.extend(leb(body.len()));
    out.extend(body);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_looping_guest_says_what_it_serves() {
        let m = looping_guest(Some(vec![7; 32]));
        assert!(m.starts_with(b"\0asm\x01\0\0\0"));
        let at = m
            .windows(rweb_view::guest::section::NAME.len())
            .position(|w| w == rweb_view::guest::section::NAME.as_bytes())
            .unwrap();
        assert!(at > 8);
        for route in [
            "/orders/{id}/actions",
            "/orders/{id}/delivery",
            "/orders/{id}/about",
            "/orders/{id}/items",
            "/orders/{id}/shipping",
            ARCHIVE,
        ] {
            assert!(
                m.windows(route.len()).any(|w| w == route.as_bytes()),
                "{route}"
            );
        }
        let payload = rweb_view::guest::section::find(&m).unwrap().unwrap();
        assert_eq!(
            Description::decode(payload).unwrap().build,
            Some(vec![7; 32])
        );
    }
}
