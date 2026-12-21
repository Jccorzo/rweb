//! `--shell-check`: the wasm shell in a real browser. Starts the example server with the
//! shell (and the example's guest module), loads the interactive page in headless Chrome with
//! a fresh profile, and checks what the shell's native tests cannot: the browser's parser,
//! WebAssembly, the worker and the DOM. Then a second server whose guest loops forever in a
//! click. Each check prints `ok` or why it failed; any failure fails the run. It writes
//! nothing and times nothing.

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
/// A document page.
const DOCUMENT: &str = "/handbook";
/// How long one wait in the page may take: the guest's time per call is one second, so a
/// stopped guest is seen well within it.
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

/// One check's outcome.
struct Outcome {
    name: &'static str,
    failed: Option<String>,
}

/// Runs the checks; `Ok(false)` when one failed.
pub fn run(
    chrome: &Path,
    server: &Path,
    shell_dir: &Path,
    guard: Duration,
    tmp: &TempDir,
) -> Result<bool> {
    let mut outcomes = Vec::new();
    {
        let server = Server::start(server, Some(shell_dir))?;
        let base = format!("http://{}", server.addr());
        let mut page = open(chrome, tmp, guard)?;
        outcomes.extend(example(&mut page, &base, guard));
        page.close();
    }
    {
        let module = tmp.child("looping-guest")?.join("guest.wasm");
        std::fs::write(&module, looping_guest())?;
        let server = Server::start_with(server, Some(shell_dir), Some(&module))?;
        let base = format!("http://{}", server.addr());
        let mut page = open(chrome, tmp, guard)?;
        outcomes.extend(looping(&mut page, &base, guard));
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
        let v = c.evaluate(expression, deadline)?;
        if v == Value::Bool(true) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(Error::new(format!(
                "`{expression}` was not true within {}s",
                WAIT.as_secs()
            )));
        }
        std::thread::sleep(crate::chrome::POLL);
    }
}

/// Clicks the middle of the element `selector` with the mouse, as a person does.
fn click(c: &mut Chrome, selector: &str) -> Result<()> {
    let deadline = Instant::now() + WAIT;
    let at = c.evaluate(
        &format!(
            "(() => {{ const r = document.querySelector('{selector}').getBoundingClientRect(); \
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

fn load(c: &mut Chrome, url: &str, guard: Duration) -> Result<()> {
    c.navigate(url)?;
    c.wait_loaded(url, None, guard).map(drop)
}

/// The example's interactive page and a document page.
fn example(c: &mut Chrome, base: &str, guard: Duration) -> Vec<Outcome> {
    let mut out = Vec::new();
    let loaded = load(c, &format!("{base}{PAGE}"), guard);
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
        "the takeover keeps the server's nodes and shows no notice",
        (|| {
            expect(
                &c.evaluate(
                    "document.querySelector('main [data-rweb-node]') === __rwebCheck.root \
                     && __rwebCheck.root.isConnected \
                     && document.querySelector('[data-rweb-id=\"status\"]').firstChild \
                        === __rwebCheck.statusText \
                     && document.querySelector('.rweb-notice') === null",
                    d,
                )?,
                || "the frame was rebuilt, or a notice shows".into(),
            )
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
            // The page answers: a script runs at once, the frame is still there, and another
            // click is taken without effect.
            let d = Instant::now() + Duration::from_secs(5);
            click(c, "[data-rweb-id=\"loop\"]")?;
            expect(
                &c.evaluate(
                    "document.querySelector('[data-rweb-id=\"loop\"]').textContent === 'Loop' \
                     && document.querySelectorAll('.rweb-notice').length === 1",
                    d,
                )?,
                || "the frame or the notice is not as it was".into(),
            )
        })(),
    ));
    out
}

/// The module of a guest serving the interactive page that draws a button saying "Loop" and,
/// on any input after its start, loops forever. Written out here as WebAssembly's binary
/// format, so the check needs no compiler for it.
pub fn looping_guest() -> Vec<u8> {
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
        routes: vec!["/orders/{id}/actions".to_owned()],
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
        let m = looping_guest();
        assert!(m.starts_with(b"\0asm\x01\0\0\0"));
        let at = m
            .windows(rweb_view::guest::section::NAME.len())
            .position(|w| w == rweb_view::guest::section::NAME.as_bytes())
            .unwrap();
        assert!(at > 8);
        assert!(
            m.windows(b"/orders/{id}/actions".len())
                .any(|w| w == b"/orders/{id}/actions")
        );
    }
}
