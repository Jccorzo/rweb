//! The checks of a page whose logic stays on its server: the orders example with
//! `RWEB_SERVER_DRIVEN=1`, whose interactive pages then have no guest module, driven in Chrome
//! by the shell: the actions page and the page about an order ([`driven`]), the delivery
//! form ([`form`]), and the page of an order's parcel, which changes by itself ([`changes`]).
//!
//! A script put into the page before any of its own ([`DRIVE`]) sees each request of the
//! exchange as the shell makes it, and does with its answer what a check asks for: holds it at
//! a gate the check opens, loses it, or puts other bytes in its place. On an address ending in
//! `?held` the page's stream waits at a gate too, and on one ending in `?late` the shell's module
//! does. The server is the real
//! one and gets every request, so what the page shows at the end says what became of a click
//! there. The page's long timers (an answer's time bound) pass when a check says so.
//!
//! How many instances a view of such a page makes, the server says itself ([`instances`]).

use std::time::Instant;

use serde_json::{Value, json};

use rweb_runtime::guest::STARTED_AGAIN;
use rweb_view::guest::answer::{AnswerRecord, OUTPUT};
use rweb_view::guest::{Input, decode_input, encode_batch};
use rweb_view::{BatchKind, Event, Limits, NodeId, decode_events};

use super::{
    ABOUT, FORM, KEPT, Outcome, WAIT, click, cold_requests, expect, follow, leb,
    link_is_the_browser_s, outcome, outcome_text, text_of, type_text, typed, wait_for,
};
use crate::chrome::Chrome;
use crate::error::{Error, Result};
use crate::server::Server;

/// See the module: `__rwebDriven` counts and keeps what the shell does and holds what the next
/// answers become (`fates`).
const DRIVE: &str = r#"if (/\/(actions|about|delivery|items|archive|parcel|shipping)$/.test(location.pathname)) {
  window.__rwebKey = (key) => document.querySelector(`[data-rweb-id="${key}"]`);
  const d = (window.__rwebDriven = {
    opened: 0, named: 0, left: 0, workers: 0, modules: 0, sent: [], fates: [], timers: new Map(), held: null,
    hold() {
      const g = (d.held = { back: false });
      const open = new Promise((resolve) => { g.go = resolve; });
      d.fates.push(async (send) => {
        const answer = await send();
        g.back = true;
        await open;
        return answer;
      });
    },
    lose() {
      d.fates.push(async (send) => {
        await (await send()).arrayBuffer();
        throw new TypeError('lost on the way');
      });
    },
    instead(bytes, ends) {
      d.fates.push(async (send) => {
        await (await send()).arrayBuffer();
        const body = new ReadableStream({
          start(c) {
            c.enqueue(Uint8Array.from(bytes));
            if (ends) c.close();
          },
        });
        return new Response(body, { headers: { 'content-type': 'application/x-rweb-output' } });
      });
    },
    timePasses() {
      for (const [id, fire] of [...d.timers]) {
        d.timers.delete(id);
        fire();
      }
    },
    // The requests left with the server until the page changes: how many there were, and the last.
    waits: 0, waiting: null, network: Promise.resolve(),
    // Ends the connection of the one that is out; the next goes once `mend` is called.
    drop() {
      d.network = new Promise((resolve) => { d.mend = resolve; });
      d.waiting.abort();
    },
    shown(is) {
      const visibilityState = is ? 'visible' : 'hidden';
      Object.defineProperty(document, 'visibilityState', { configurable: true, value: visibilityState });
      document.dispatchEvent(new Event('visibilitychange'));
    },
  });
  window.Worker = class extends Worker {
    constructor(...a) {
      super(...a);
      d.workers++;
    }
  };
  const { compileStreaming, instantiateStreaming } = WebAssembly;
  if (location.search === '?late') {
    const late = new Promise((resolve) => { d.late = resolve; });
    WebAssembly.instantiateStreaming = async (...a) => {
      await late;
      return instantiateStreaming.apply(WebAssembly, a);
    };
  }
  // The loader stops reading the page's stream once that named the page's instance.
  const { cancel } = ReadableStreamDefaultReader.prototype;
  ReadableStreamDefaultReader.prototype.cancel = function (...a) {
    d.named++;
    return cancel.apply(this, a);
  };
  WebAssembly.compileStreaming = (...a) => {
    d.modules++;
    return compileStreaming.apply(WebAssembly, a);
  };
  const { setTimeout, clearTimeout, fetch } = window;
  const open = new Promise((resolve) => { d.open = resolve; });
  let last = 0;
  window.setTimeout = (fire, ms, ...a) => {
    if (!(ms >= 10_000)) return setTimeout(fire, ms, ...a);
    d.timers.set(--last, fire);
    return last;
  };
  window.clearTimeout = (id) => d.timers.delete(id) || clearTimeout(id);
  window.fetch = (...a) => {
    const send = () => fetch.apply(window, a);
    const r = a[0];
    if (!(r instanceof Request)) return send();
    if (r.method === 'GET' && r.url === location.href) {
      d.opened++;
      const answer = send();
      return location.search === '?held' ? open.then(() => answer) : answer;
    }
    if (r.headers.has('x-rweb-leave')) d.left++;
    if (r.headers.has('x-rweb-wait')) {
      d.waits++;
      const out = (d.waiting = new AbortController());
      const signal = AbortSignal.any([r.signal, out.signal]);
      return d.network.then(() => fetch.call(window, r, { signal }));
    }
    if (!r.headers.has('x-rweb-seq')) return send();
    const sent = { page: r.headers.get('x-rweb-page'), seq: r.headers.get('x-rweb-seq') };
    d.sent.push(sent);
    r.clone().arrayBuffer().then((b) => { sent.body = Array.from(new Uint8Array(b)); });
    const fate = d.fates.shift();
    return fate ? fate(send) : send();
  };
}"#;

/// One events request the shell made: the page's name in it, its number, and what it asked
/// for (the key of each node clicked, what became of a control or a form, or [`WHOLE`]).
struct Sent {
    page: String,
    what: (String, Vec<String>),
}

/// What a request for a whole frame is written as in [`Sent::what`].
const WHOLE: &str = "(a whole frame)";

/// The events requests of the page so far.
fn sent(c: &mut Chrome) -> Result<Vec<Sent>> {
    wait_for(c, "__rwebDriven.sent.every((s) => s.body)")?;
    let seen = c.evaluate(
        "JSON.stringify([__rwebDriven.sent, \
         [...document.querySelectorAll('main [data-rweb-id]')] \
           .map((e) => [e.dataset.rwebNode, e.dataset.rwebId])])",
        Instant::now() + WAIT,
    )?;
    let seen: Value = serde_json::from_str(seen.as_str().unwrap_or("[]"))?;
    let key = |node: String| {
        let named = seen[1].as_array().into_iter().flatten();
        let mut named = named.filter(|k| k[0].as_str() == Some(&node));
        named.next().and_then(|k| k[1].as_str()).map(str::to_owned)
    };
    let mut all = Vec::new();
    for s in seen[0].as_array().into_iter().flatten() {
        let body: Vec<u8> = serde_json::from_value(s["body"].clone())?;
        let unread = |e: String| Error::new(format!("a request the server cannot read: {e}"));
        let mut asked = Vec::new();
        for i in decode_input(&body).map_err(|e| unread(e.to_string()))? {
            match i {
                Input::Events(events) => {
                    let events = decode_events(&events, &Limits::DEFAULT)
                        .map_err(|e| unread(e.to_string()))?;
                    let key = |node: &NodeId| {
                        key(node.to_string()).unwrap_or_else(|| format!("(node {node})"))
                    };
                    asked.extend(events.iter().map(|e| match e {
                        Event::Click { node } => key(node),
                        Event::Value { node, value, .. } => format!("{}: {value}", key(node)),
                        Event::Change { node, .. } => format!("{} changed", key(node)),
                        Event::Submit { node, .. } => format!("{} submitted", key(node)),
                        Event::Timer { timer } => format!("timer {timer}"),
                        other => format!("({other:?})"),
                    }));
                }
                Input::Resync => asked.push(WHOLE.to_owned()),
                // This page asks its browser for nothing but timers.
                Input::Response(r) if r.known_outcome() == Some(rweb_view::vocab::Outcome::Ok) => {
                    asked.push(format!("timer {} ok", r.request));
                }
                _ => asked.push("(another record)".to_owned()),
            }
        }
        let text = |v: &Value| v.as_str().unwrap_or("").to_owned();
        all.push(Sent {
            page: text(&s["page"]),
            what: (text(&s["seq"]), asked),
        });
    }
    Ok(all)
}

/// How many events requests the page made so far.
pub(super) fn requests(c: &mut Chrome) -> Result<usize> {
    Ok(sent(c)?.len())
}

/// Fails unless the page's events requests so far are `expected` (their numbers, and what they
/// asked for), all under one name.
pub fn exchange(c: &mut Chrome, expected: &[(&str, &[&str])]) -> Result<()> {
    let sent = sent(c)?;
    let made: Vec<_> = sent.iter().map(|s| &s.what).collect();
    let same = made.len() == expected.len()
        && made
            .iter()
            .zip(expected)
            .all(|(m, e)| m.0 == e.0 && m.1 == e.1);
    if !same {
        return Err(Error::new(format!("it asked {made:?}, not {expected:?}")));
    }
    if sent.iter().any(|s| s.page != sent[0].page) {
        return Err(Error::new("it named two pages"));
    }
    Ok(())
}

/// The page is live and nothing of its exchange is on its way: each request has its time bound
/// from when it is made until its answer is in.
pub(super) const QUIET: &str = "performance.getEntriesByName('rweb-interactive').length > 0 \
                     && __rwebDriven.timers.size === 0";

/// When the document shown now was started, which tells it from every other.
pub(super) fn document(c: &mut Chrome) -> Result<f64> {
    let v = c.evaluate("performance.timeOrigin", Instant::now() + WAIT)?;
    v.as_f64()
        .ok_or(Error::new("the page has no `performance.timeOrigin`"))
}

/// Waits until a document other than `before` is shown and `ready` is true in it.
pub(super) fn next_document(c: &mut Chrome, before: f64, ready: &str) -> Result<()> {
    let deadline = Instant::now() + WAIT;
    let expression = format!("performance.timeOrigin !== {before} && {ready}");
    loop {
        // Between two documents there is nothing to ask: that is "not yet".
        let seen = c.evaluate(&expression, deadline + WAIT);
        if matches!(seen, Ok(Value::Bool(true))) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(Error::new(format!(
                "deadlock guard: no other document with `{ready}` within {}s (saw {seen:?})",
                WAIT.as_secs()
            )));
        }
        std::thread::sleep(crate::chrome::POLL);
    }
}

/// Loads order `id`'s actions page and waits until it is live.
pub(super) fn live(c: &mut Chrome, base: &str, id: u32) -> Result<()> {
    load(c, &format!("{base}/orders/{id}/actions"), QUIET)
}

/// Loads `url` and waits until `ready` is true in it.
pub(super) fn load(c: &mut Chrome, url: &str, ready: &str) -> Result<()> {
    let before = document(c)?;
    c.navigate(url)?;
    next_document(c, before, ready)
}

pub(super) fn run(c: &mut Chrome, script: &str) -> Result<()> {
    c.evaluate(&format!("{script}, true"), Instant::now() + WAIT)
        .map(drop)
}

/// Waits until the status text starts with `text`.
pub(super) fn status(c: &mut Chrome, text: &str) -> Result<()> {
    let read = text_of("status");
    let starts = format!("{read}?.startsWith({}) === true", json!(text));
    wait_for(c, &starts).map_err(|e| {
        let seen = c.evaluate(&read, Instant::now() + WAIT);
        Error::new(format!("{e}; it says {seen:?}"))
    })
}

pub(super) fn press(c: &mut Chrome, key: &str) -> Result<()> {
    click(c, &format!("[data-rweb-id=\"{key}\"]"))
}

/// Waits until the notice says `text`.
fn notice(c: &mut Chrome, text: &str) -> Result<()> {
    wait_for(
        c,
        &format!(
            "(document.querySelector('.rweb-notice')?.textContent ?? '').includes({})",
            json!(text)
        ),
    )
}

/// Fails unless a click on `key` asks the server for nothing, and changes nothing.
fn takes_no_input(c: &mut Chrome, key: &str) -> Result<()> {
    let read = "JSON.stringify([__rwebDriven.sent.length, \
                document.querySelector('main').textContent])";
    let before = c.evaluate(read, Instant::now() + WAIT)?;
    press(c, key)?;
    let after = c.evaluate(read, Instant::now() + WAIT)?;
    if after == before {
        Ok(())
    } else {
        Err(Error::new(format!(
            "a click changed {before} into {after} on a page that takes none"
        )))
    }
}

/// Has the server forget the page shown now, as if it had ended it: from inside the page, with
/// the page's own name.
pub(super) fn forget(c: &mut Chrome) -> Result<()> {
    let page = name(c)?;
    let told = c.evaluate(
        &format!(
            "fetch('/_rweb/page', {{ method: 'POST', headers: {{ 'x-rweb-page': {}, \
             'x-rweb-leave': '1', 'content-type': 'application/x-rweb-input' }} }}) \
             .then((r) => r.ok)",
            json!(page)
        ),
        Instant::now() + WAIT,
    )?;
    expect(&told, || "the server did not take the page's leave".into())
}

/// The name of the page shown now, from its last events request.
fn name(c: &mut Chrome) -> Result<String> {
    let last = sent(c)?.pop();
    last.map(|s| s.page)
        .ok_or(Error::new("the page made no events request"))
}

/// Puts [`DRIVE`] into every document from now on.
pub(super) fn scripted(c: &mut Chrome) -> Result<()> {
    let script = json!({ "source": DRIVE });
    c.call(
        "Page.addScriptToEvaluateOnNewDocument",
        script,
        Instant::now() + WAIT,
    )
    .map(drop)
}

/// The page a server drives, from its load to being left.
pub fn driven(c: &mut Chrome, base: &str) -> Vec<Outcome> {
    let mut out = Vec::new();
    let loaded = c
        .call("Network.enable", json!({}), Instant::now() + WAIT)
        .and_then(|_| scripted(c))
        .and_then(|()| {
            c.keep_events("Network.");
            live(c, base, 1)
        });
    let loaded_ok = loaded.is_ok();
    out.push(outcome("a page its server drives goes live", loaded));
    if !loaded_ok {
        return out;
    }
    let checks: [(&'static str, Check); 11] = [
        (
            "its load asks for the HTML, the head's shell files and the page's stream, once \
             each: no module, and no worker",
            no_module,
        ),
        (
            "its first frame is in the HTML, and going live keeps the server's nodes and shows \
             no notice",
            |c, _| {
                expect(
                    &c.evaluate(
                        &format!(
                            "__rwebCheck.text.includes('Order #1') && !__rwebCheck.interactive \
                             && {KEPT}"
                        ),
                        Instant::now() + WAIT,
                    )?,
                    || "no frame at parse time, the frame was rebuilt, or a notice shows".into(),
                )
            },
        ),
        (
            "a click goes to the page's server, whose answer changes the text in place",
            click_in_place,
        ),
        (
            "clicks made while an answer is on its way go up in order, once each",
            while_held,
        ),
        (
            "clicks made before the page is live wait, and go up together in order",
            before_live,
        ),
        (
            "a lost answer is asked for again; its click is not applied twice",
            lost,
        ),
        (
            "a page its server no longer has is loaded again once and says so; gone again, it \
             stays, not interactive",
            unknown,
        ),
        (
            "a batch the page cannot take is not drawn: a whole frame is asked for",
            bad_batch,
        ),
        (
            "an answer that is not one, is too large or never ends stops the page at its last \
             frame",
            hostile,
        ),
        (
            "leaving the page tells its server; going back to it makes it live again",
            left,
        ),
        (
            "a link is the browser's: it is followed, and the page's server hears of no click",
            links,
        ),
    ];
    for (name, check) in checks {
        out.push(outcome(name, check(c, base)));
    }
    out
}

type Check = fn(&mut Chrome, &str) -> Result<()>;

/// How many instances the server makes for the views of a page it drives, by its own count
/// (`server` counts: [`Server::live_pages`]): one for a page that is live, and none for a page
/// that is not, however it was asked for.
pub fn instances(c: &mut Chrome, base: &str, server: &mut Server) -> Vec<Outcome> {
    let ready = c
        .call("Network.enable", json!({}), Instant::now() + WAIT)
        .and_then(|_| scripted(c));
    if let Err(e) = ready {
        return vec![outcome("the pages a server drives are counted", Err(e))];
    }
    type Check = fn(&mut Chrome, &str, &mut Server) -> Result<()>;
    let checks: [(&'static str, Check); 4] = [
        (
            "a view of a page its server drives is one instance there, by the server's count: \
             loaded, loaded again, left (none) and gone back to",
            one_a_view,
        ),
        (
            "a page left before the shell is in leaves none; gone back to, it is live and is one",
            left_early,
        ),
        (
            "where the shell cannot start, the HTML stays and no instance does",
            no_shell,
        ),
        (
            "with scripts off, such a page is asked for once, and is no instance",
            no_scripts,
        ),
    ];
    let checks = checks.into_iter();
    checks
        .map(|(name, check)| outcome(name, check(c, base, server)))
        .collect()
}

/// The page of an order's parcel, which changes when the parcel moves on, whoever moves it
/// (`server` does: [`Server::move_parcel`]), and what it leaves on the server.
pub fn changes(c: &mut Chrome, base: &str, server: &mut Server) -> Vec<Outcome> {
    if let Err(e) = scripted(c) {
        return vec![outcome("a page changes by itself", Err(e))];
    }
    type Check = fn(&mut Chrome, &str, &mut Server) -> Result<()>;
    let checks: [(&'static str, Check); 4] = [
        (
            "a page shows what changed on its server, with no event sent",
            by_itself,
        ),
        (
            "with its connection dropped it stays as it is and takes a click, and what it missed \
             comes with the next one",
            dropped,
        ),
        (
            "loaded again, left and gone back to, it leaves no request with the server that nobody \
             waits for",
            held_by_nobody,
        ),
        (
            "hidden, it leaves none, and it catches up once it is shown",
            hidden,
        ),
    ];
    let checks = checks.into_iter();
    checks
        .map(|(name, check)| outcome(name, check(c, base, server)))
        .collect()
}

/// The page is live, and all that is on its way is one request left with the server.
const LEFT_ONE: &str = "performance.getEntriesByName('rweb-interactive').length > 0 \
                        && __rwebDriven.waits > 0 && __rwebDriven.timers.size === 1";

/// Loads the page of order `id`'s parcel and waits until it left a request with the server.
fn parcel(c: &mut Chrome, base: &str, id: u32) -> Result<()> {
    load(c, &format!("{base}/orders/{id}/parcel"), LEFT_ONE)
}

/// Waits until the page says that its parcel is at `step`.
fn at(c: &mut Chrome, step: &str) -> Result<()> {
    wait_for(c, &format!("{} === {}", text_of("step"), json!(step)))
}

fn by_itself(c: &mut Chrome, base: &str, server: &mut Server) -> Result<()> {
    parcel(c, base, 42)?;
    at(c, "Waiting to be packed.")?;
    server.move_parcel(42)?;
    at(c, "Packed.")?;
    wait_for(c, LEFT_ONE)?;
    // The one request every such page makes when it is live, with nothing of the user's in it.
    exchange(c, &[("1", &[])])
}

/// Goes on with the page of [`by_itself`].
fn dropped(c: &mut Chrome, base: &str, server: &mut Server) -> Result<()> {
    run(c, "__rwebDriven.drop()")?;
    server.move_parcel(42)?;
    // Another is due, and waits for the network.
    wait_for(c, "__rwebDriven.waits === 3")?;
    at(c, "Packed.")?;
    run(c, "__rwebDriven.mend()")?;
    at(c, "On its way.")?;
    wait_for(c, LEFT_ONE)?;
    exchange(c, &[("1", &[])])?;
    run(c, "__rwebDriven.drop()")?;
    press(c, "move")?;
    at(c, "Delivered.")?;
    exchange(c, &[("1", &[]), ("2", &["move"])])?;
    away(c, base)?;
    counted(server, 0)
}

fn held_by_nobody(c: &mut Chrome, base: &str, server: &mut Server) -> Result<()> {
    parcel(c, base, 3)?;
    counted(server, 1)?;
    let before = document(c)?;
    c.call("Page.reload", json!({}), Instant::now() + WAIT)?;
    next_document(c, before, LEFT_ONE)?;
    counted(server, 1)?;
    server.move_parcel(3)?;
    at(c, "Packed.")?;
    away(c, base)?;
    counted(server, 0)?;
    back(c, LEFT_ONE)?;
    counted(server, 1)?;
    at(c, "Packed.")?;
    server.move_parcel(3)?;
    at(c, "On its way.")?;
    away(c, base)?;
    counted(server, 0)
}

fn hidden(c: &mut Chrome, base: &str, server: &mut Server) -> Result<()> {
    parcel(c, base, 2)?;
    run(c, "__rwebDriven.shown(false)")?;
    // The request that is out runs to its end; no other follows.
    server.move_parcel(2)?;
    at(c, "Packed.")?;
    wait_for(c, QUIET)?;
    server.move_parcel(2)?;
    let seen = c.evaluate("__rwebDriven.waits", Instant::now() + WAIT)?;
    if seen != json!(1) {
        return Err(Error::new(format!("a hidden page left {seen} requests")));
    }
    at(c, "Packed.")?;
    run(c, "__rwebDriven.shown(true)")?;
    at(c, "On its way.")?;
    wait_for(c, LEFT_ONE)
}

/// Waits until `server` keeps `expected` pages.
fn counted(server: &mut Server, expected: usize) -> Result<()> {
    let deadline = Instant::now() + WAIT;
    loop {
        let live = server.live_pages()?;
        if live == expected {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(Error::new(format!(
                "the server keeps {live} pages, not {expected}"
            )));
        }
        std::thread::sleep(crate::chrome::POLL);
    }
}

/// Fails unless the page shown is live, was asked for once, and is all its server keeps.
fn the_only_one(c: &mut Chrome, server: &mut Server) -> Result<()> {
    wait_for(c, &format!("{QUIET} && __rwebDriven.opened === 1"))?;
    counted(server, 1)?;
    press(c, "refresh")?;
    status(c, "Ada: ")
}

/// Loads a page that nothing drives.
fn away(c: &mut Chrome, base: &str) -> Result<()> {
    load(
        c,
        &format!("{base}{}", super::DOCUMENT),
        "document.readyState === 'complete'",
    )
}

/// Goes back, to a document that is `ready`: a new one, or the one that was left.
pub(super) fn back(c: &mut Chrome, ready: &str) -> Result<()> {
    let here = document(c)?;
    run(c, "history.back()")?;
    next_document(c, here, ready)
}

fn one_a_view(c: &mut Chrome, base: &str, server: &mut Server) -> Result<()> {
    live(c, base, 1)?;
    // None went before it: a second one would be there by now.
    let live = server.live_pages()?;
    if live != 1 {
        return Err(Error::new(format!("one load made {live} instances")));
    }
    the_only_one(c, server)?;
    let before = document(c)?;
    c.call("Page.reload", json!({}), Instant::now() + WAIT)?;
    next_document(c, before, QUIET)?;
    the_only_one(c, server)?;
    away(c, base)?;
    counted(server, 0)?;
    let here = document(c)?;
    back(c, &format!("performance.timeOrigin > {here} && {QUIET}"))?;
    the_only_one(c, server)?;
    away(c, base)?;
    counted(server, 0)
}

fn left_early(c: &mut Chrome, base: &str, server: &mut Server) -> Result<()> {
    let url = format!("{base}{}?late", super::PAGE);
    load(c, &url, "__rwebDriven.named === 1")?;
    counted(server, 1)?;
    away(c, base)?;
    counted(server, 0)?;
    back(c, "typeof __rwebDriven.late === 'function'")?;
    run(c, "__rwebDriven.late()")?;
    wait_for(c, QUIET)?;
    counted(server, 1)?;
    press(c, "refresh")?;
    status(c, "Ada: ")?;
    away(c, base)?;
    counted(server, 0)
}

fn no_shell(c: &mut Chrome, base: &str, server: &mut Server) -> Result<()> {
    let block = |c: &mut Chrome, urls: &[&str]| {
        let urls = json!({ "urls": urls });
        c.call("Network.setBlockedURLs", urls, Instant::now() + WAIT)
    };
    block(c, &["*_bg.wasm"])?;
    let url = format!("{base}{}", super::PAGE);
    let checked = load(
        c,
        &url,
        "__rwebDriven.opened === 1 && __rwebDriven.left === 1",
    )
    .and_then(|()| counted(server, 0))
    .and_then(|()| status(c, "Order #1"));
    block(c, &[])?;
    checked
}

fn no_scripts(c: &mut Chrome, base: &str, server: &mut Server) -> Result<()> {
    let scripts = |c: &mut Chrome, off: bool| {
        let value = json!({ "value": off });
        let method = "Emulation.setScriptExecutionDisabled";
        c.call(method, value, Instant::now() + WAIT)
    };
    let url = format!("{base}{}", super::PAGE);
    away(c, base)?;
    c.keep_events("Network.");
    c.take_events();
    scripts(c, true)?;
    let loaded = load(c, &url, "document.readyState === 'complete'").and_then(|()| {
        // The check's own script runs all the same.
        let none = "performance.getEntriesByName('rweb-loader').length === 0";
        expect(&c.evaluate(none, Instant::now() + WAIT)?, || {
            "a script of the page ran".into()
        })
    });
    scripts(c, false)?;
    loaded?;
    let made = super::requests(&c.take_events().0);
    let asked = made.iter().filter(|(u, _)| *u == url).count();
    if asked != 1 {
        return Err(Error::new(format!(
            "it was asked for {asked} times: {made:?}"
        )));
    }
    counted(server, 0)
}

fn no_module(c: &mut Chrome, _: &str) -> Result<()> {
    let cold = cold_requests(c)?;
    // The page's own address again, for its stream; that one the loader asks for.
    let mut expected = cold.expected;
    expected.push(expected[0].clone());
    expected.sort();
    if cold.made != expected {
        return Err(Error::new(format!(
            "requests {:?}, expected {expected:?}",
            cold.made
        )));
    }
    let seen = c.evaluate(
        "JSON.stringify([__rwebDriven.opened, __rwebDriven.modules, __rwebDriven.workers, \
         document.querySelectorAll('link[href*=\"/_rweb/guest/\"]').length])",
        Instant::now() + WAIT,
    )?;
    if seen.as_str() == Some("[1,0,0,0]") {
        Ok(())
    } else {
        Err(Error::new(format!(
            "streams asked for, modules compiled, workers started and modules named: {seen}"
        )))
    }
}

fn click_in_place(c: &mut Chrome, _: &str) -> Result<()> {
    c.take_events();
    press(c, "refresh")?;
    status(c, "Ada: ")?;
    wait_for(c, QUIET)?;
    exchange(c, &[("1", &["refresh"])])?;
    expect(
        &c.evaluate(
            &format!(
                "{KEPT} && !performance.getEntriesByType('resource') \
                 .some((e) => e.name.includes('/_rweb/rpc/'))"
            ),
            Instant::now() + WAIT,
        )?,
        || "a node was replaced, a notice shows, or the browser called a server function".into(),
    )
}

/// Goes on with the page of [`click_in_place`].
fn while_held(c: &mut Chrome, _: &str) -> Result<()> {
    run(c, "__rwebDriven.hold()")?;
    press(c, "refresh")?;
    wait_for(c, "__rwebDriven.held.back")?;
    for key in ["cancel", "refresh", "refresh"] {
        press(c, key)?;
    }
    // The server has answered; the page does not have it, and one request is out at a time.
    exchange(c, &[("1", &["refresh"]), ("2", &["refresh"])])?;
    run(c, "__rwebDriven.held.go()")?;
    wait_for(c, &format!("__rwebDriven.sent.length > 2 && {QUIET}"))?;
    exchange(
        c,
        &[
            ("1", &["refresh"]),
            ("2", &["refresh"]),
            ("3", &["cancel", "refresh", "refresh"]),
        ],
    )?;
    // The server cancelled the order, so it does not cancel it again.
    press(c, "cancel")?;
    status(c, "Could not cancel: ")
}

fn before_live(c: &mut Chrome, base: &str) -> Result<()> {
    load(
        c,
        &format!("{base}/orders/2/actions?held"),
        "__rwebDriven.opened === 1",
    )?;
    for key in ["refresh", "cancel", "refresh"] {
        press(c, key)?;
    }
    expect(
        &c.evaluate(
            &format!(
                "__rwebDriven.sent.length === 0 && {KEPT} \
                 && performance.getEntriesByName('rweb-interactive').length === 0"
            ),
            Instant::now() + WAIT,
        )?,
        || "a click went up, or something was drawn, before the page was live".into(),
    )?;
    run(c, "__rwebDriven.open()")?;
    wait_for(c, &format!("__rwebDriven.sent.length > 0 && {QUIET}"))?;
    exchange(c, &[("1", &["refresh", "cancel", "refresh"])])?;
    expect(&c.evaluate(KEPT, Instant::now() + WAIT)?, || {
        "the page was drawn again, or a notice shows".into()
    })
}

fn lost(c: &mut Chrome, base: &str) -> Result<()> {
    live(c, base, 3)?;
    run(c, "__rwebDriven.lose()")?;
    press(c, "cancel")?;
    // Applied twice, it would say the order is not open.
    status(c, "Order #3 cancelled")?;
    wait_for(c, QUIET)?;
    exchange(c, &[("1", &["cancel"]), ("1", &["cancel"])])?;
    press(c, "refresh")?;
    status(c, "Edsger: ")?;
    expect(
        &c.evaluate(
            "document.querySelector('.rweb-notice') === null",
            Instant::now() + WAIT,
        )?,
        || "a notice shows".into(),
    )
}

fn unknown(c: &mut Chrome, base: &str) -> Result<()> {
    live(c, base, 42)?;
    press(c, "refresh")?;
    status(c, "Barbara: ")?;
    forget(c)?;
    let before = document(c)?;
    press(c, "refresh")?;
    next_document(c, before, QUIET)?;
    notice(c, "started again")?;
    press(c, "refresh")?;
    status(c, "Barbara: ")?;
    notice(c, "started again")?;
    forget(c)?;
    let before = document(c)?;
    press(c, "cancel")?;
    notice(c, "does not respond to input")?;
    takes_no_input(c, "refresh")?;
    // It is not loaded again, and says nothing of the click it could not take.
    if document(c)? != before {
        return Err(Error::new("it was loaded again a second time"));
    }
    status(c, "Barbara: ")?;
    // A load of the user's own starts anew.
    live(c, base, 42)?;
    press(c, "cancel")?;
    status(c, "Order #42 cancelled")?;
    expect(
        &c.evaluate(
            "document.querySelector('.rweb-notice') === null && sessionStorage.length === 0",
            Instant::now() + WAIT,
        )?,
        || "it still says it was started again, or keeps a mark".into(),
    )
}

/// The answer made of `outputs`, to its end.
pub(super) fn answer(outputs: &[Vec<u8>]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for o in outputs {
        AnswerRecord::Output(o.clone()).encode(&mut bytes);
    }
    AnswerRecord::End { busy: false }.encode(&mut bytes);
    bytes
}

pub(super) fn instead(c: &mut Chrome, bytes: &[u8], ends: bool) -> Result<()> {
    run(
        c,
        &format!("__rwebDriven.instead({}, {ends})", json!(bytes)),
    )
}

fn bad_batch(c: &mut Chrome, base: &str) -> Result<()> {
    live(c, base, 2)?;
    let mut batch = Vec::new();
    encode_batch(&mut batch, BatchKind::Patch, &[0xff; 7]);
    instead(c, &answer(&[batch]), true)?;
    press(c, "refresh")?;
    status(c, "Grace: ")?;
    wait_for(c, QUIET)?;
    exchange(c, &[("1", &["refresh"]), ("2", &[WHOLE])])
}

fn hostile(c: &mut Chrome, base: &str) -> Result<()> {
    // An output's record that says it is larger than any may be; its bytes need not come.
    let mut large = leb(OUTPUT as usize);
    large.extend(leb(1 << 30));
    for (what, bytes) in [
        ("bytes that are no answer", vec![0xff; 32]),
        ("an output that is none", answer(&[vec![0xff; 9]])),
        ("an output too large", large),
    ] {
        live(c, base, 2)?;
        instead(c, &bytes, false)?;
        press(c, "refresh")?;
        at_last_frame(c).map_err(|e| Error::new(format!("{what}: {e}")))?;
        exchange(c, &[("1", &["refresh"])]).map_err(|e| Error::new(format!("{what}: {e}")))?;
    }
    live(c, base, 2)?;
    for _ in 0..2 {
        instead(c, &[], false)?;
    }
    press(c, "refresh")?;
    for tries in 1..=2 {
        wait_for(
            c,
            &format!(
                "__rwebDriven.sent.length === {tries} && __rwebDriven.fates.length === {} \
                 && __rwebDriven.timers.size === 1",
                2 - tries
            ),
        )?;
        run(c, "__rwebDriven.timePasses()")?;
    }
    at_last_frame(c).map_err(|e| Error::new(format!("one that never ends: {e}")))?;
    exchange(c, &[("1", &["refresh"]), ("1", &["refresh"])])
}

/// The page stopped, says so, still shows its last frame (as it started), and takes no input.
fn at_last_frame(c: &mut Chrome) -> Result<()> {
    notice(c, "This page stopped: ")?;
    status(c, "Order #2")?;
    takes_no_input(c, "refresh")
}

fn left(c: &mut Chrome, base: &str) -> Result<()> {
    live(c, base, 2)?;
    for _ in 0..2 {
        press(c, "refresh")?;
        status(c, "Grace: ")?;
        wait_for(c, QUIET)?;
    }
    let page = name(c)?;
    load(
        c,
        &format!("{base}{}", super::DOCUMENT),
        "document.readyState === 'complete'",
    )?;
    // A server that still had it would refuse the first request's number as an old one (409).
    wait_for(
        c,
        &format!(
            "fetch('/_rweb/page', {{ method: 'POST', body: new Uint8Array(), headers: {{ \
             'x-rweb-page': {}, 'x-rweb-seq': '1', \
             'content-type': 'application/x-rweb-input' }} }}).then((r) => r.status === 410)",
            json!(page)
        ),
    )?;
    // Kept in the browser's memory or not, the page gone back to is a live one.
    let here = document(c)?;
    run(c, "history.back()")?;
    next_document(
        c,
        here,
        &format!("performance.timeOrigin > {here} && {QUIET}"),
    )?;
    press(c, "refresh")?;
    status(c, "Grace: ")?;
    if name(c)? == page {
        return Err(Error::new("it goes on under the name it left"));
    }
    Ok(())
}

fn links(c: &mut Chrome, base: &str) -> Result<()> {
    load(c, &format!("{base}{ABOUT}"), QUIET)?;
    link_is_the_browser_s(c)?;
    wait_for(c, QUIET)?;
    exchange(c, &[("1", &["note"])])?;
    follow(c, "handbook", super::DOCUMENT)
}

/// The form page a server drives, typed into before it is live and while an answer is on its
/// way, and submitted with Enter and with its button.
pub fn form(c: &mut Chrome, base: &str) -> Vec<Outcome> {
    let mut out = Vec::new();
    // The page's stream waits at its gate.
    let loaded = scripted(c).and_then(|()| {
        load(
            c,
            &format!("{base}{FORM}?held"),
            "__rwebDriven.opened === 1",
        )
    });
    let loaded_ok = loaded.is_ok();
    out.push(outcome("a form page its server drives loads", loaded));
    if !loaded_ok {
        return out;
    }
    let checks: [(&'static str, Check); 7] = [
        (
            "text typed before such a form is live stays as typed, and its server hears of it once",
            typed_before_live,
        ),
        (
            "Enter submits it once; what is typed while the answer is on its way stays as typed, \
             and the answer says what is missing",
            typed_while_held,
        ),
        (
            "filled in while an answer is on its way, it saves; its controls stay as the user \
             left them",
            saved,
        ),
        (
            "a text longer than its input takes goes back, and the page says why until it takes \
             one",
            too_long,
        ),
        (
            "started again because its server no longer has it, which Chrome does with an empty \
             form, it keeps what was entered, says that it was, and does not submit by itself",
            started_again,
        ),
        (
            "left for another page and gone back to, it keeps what was entered, which was in the \
             tab's history only on the way",
            gone_back_to,
        ),
        (
            "when the load that starts it again fails, no later visit to its address finds what was \
             entered",
            not_loaded_again,
        ),
    ];
    for (name, check) in checks {
        out.push(outcome(name, check(c, base)));
    }
    out
}

fn typed_before_live(c: &mut Chrome, _: &str) -> Result<()> {
    press(c, "recipient")?;
    type_text(c, "Ada")?;
    typed(c, "recipient", "Ada")?;
    run(c, "__rwebDriven.open()")?;
    wait_for(c, &format!("__rwebDriven.sent.length > 0 && {QUIET}"))?;
    typed(c, "recipient", "Ada")?;
    exchange(c, &[("1", &["recipient: Ada"])])?;
    as_served(c)
}

/// Fails unless the page shows the form the server wrote, and no notice.
fn as_served(c: &mut Chrome) -> Result<()> {
    expect(
        &c.evaluate(
            "document.querySelector('main [data-rweb-node]') === __rwebCheck.root \
             && __rwebCheck.root.isConnected \
             && document.querySelector('.rweb-notice') === null",
            Instant::now() + WAIT,
        )?,
        || "the form was drawn again, or a notice shows".into(),
    )
}

/// Goes on with the page of [`typed_before_live`].
fn typed_while_held(c: &mut Chrome, _: &str) -> Result<()> {
    run(c, "__rwebDriven.hold()")?;
    super::press(c, "Enter", 1)?;
    wait_for(c, "__rwebDriven.held.back")?;
    // The server has answered; the page does not have it.
    type_text(c, " Lovelace")?;
    typed(c, "recipient", "Ada Lovelace")?;
    outcome_text(c, "")?;
    run(c, "__rwebDriven.held.go()")?;
    outcome_text(c, "Choose a delivery window.")?;
    wait_for(c, QUIET)?;
    typed(c, "recipient", "Ada Lovelace")?;
    exchange(
        c,
        &[("1", &["recipient: Ada"]), ("2", &["delivery submitted"])],
    )?;
    as_served(c)
}

/// Goes on with the page of [`typed_while_held`].
fn saved(c: &mut Chrome, _: &str) -> Result<()> {
    run(c, "__rwebDriven.hold()")?;
    // The user leaves the recipient, which is what its server hears first.
    click(c, "[data-rweb-id=\"window\"] label")?;
    wait_for(c, "__rwebDriven.held.back")?;
    press(c, "gift")?;
    press(c, "note")?;
    type_text(c, "Ring twice.")?;
    press(c, "save")?;
    run(c, "__rwebDriven.held.go()")?;
    outcome_text(c, "Saved.")?;
    wait_for(c, QUIET)?;
    exchange(
        c,
        &[
            ("1", &["recipient: Ada"]),
            ("2", &["delivery submitted"]),
            ("3", &["recipient: Ada Lovelace"]),
            (
                "4",
                &["window changed", "gift changed", "delivery submitted"],
            ),
        ],
    )?;
    expect(
        &c.evaluate(
            "__rwebKey('recipient').value === 'Ada Lovelace' \
             && __rwebKey('window').querySelector('input').checked \
             && __rwebKey('gift').querySelector('input').checked \
             && __rwebKey('note').value === 'Ring twice.'",
            Instant::now() + WAIT,
        )?,
        || "the controls are not as the user left them".into(),
    )?;
    as_served(c)
}

/// Goes on with the page of [`saved`].
fn too_long(c: &mut Chrome, _: &str) -> Result<()> {
    press(c, "note")?;
    // As a paste does.
    let long = json!({ "text": "x".repeat(Limits::DEFAULT.max_input_bytes) });
    c.call("Input.insertText", long, Instant::now() + WAIT)?;
    notice(c, "That text was not taken: ")?;
    typed(c, "note", "Ring twice.")?;
    type_text(c, "!")?;
    wait_for(c, "document.querySelector('.rweb-notice') === null")
}

/// What the text inputs of the form show.
const TEXTS: &str = "__rwebKey('recipient').value + '|' + __rwebKey('note').value";

/// Loads the form of order 3 with the shell's module at a gate, in every document of that address,
/// and fills it in once it is live.
fn filled_in(c: &mut Chrome, base: &str) -> Result<()> {
    load(c, &format!("{base}/orders/3/delivery?late"), LATE)?;
    run(c, "__rwebDriven.late()")?;
    wait_for(c, QUIET)?;
    press(c, "recipient")?;
    type_text(c, "Grace")?;
    // The user leaves the recipient, which tells its server and brings the page's name.
    click(c, "[data-rweb-id=\"window\"] label")?;
    press(c, "note")?;
    wait_for(c, &format!("__rwebDriven.sent.length > 0 && {QUIET}"))?;
    type_text(c, "Ring once.")?;
    wait_for(c, &format!("{TEXTS} === 'Grace|Ring once.'"))
}

/// The document is whole, and the shell's module waits at its gate.
const LATE: &str = "document.readyState === 'complete' && typeof __rwebDriven.late === 'function'";

/// The document that came for the one of [`filled_in`], by a load the shell made, waits at its gate
/// with the form as Chrome shows it: empty. Then the shell comes in, and fills it in.
fn as_filled_in(c: &mut Chrome, said: &str) -> Result<()> {
    let read = format!(
        "JSON.stringify([{TEXTS}, Object.keys(history.state ?? {{}}), \
         performance.getEntriesByType('navigation')[0].type])"
    );
    let seen = c.evaluate(&read, Instant::now() + WAIT)?;
    if seen.as_str() != Some("[\"|\",[\"rweb-kept\"],\"reload\"]") {
        return Err(Error::new(format!(
            "before the shell, the texts, what was kept and the load are {seen}"
        )));
    }
    run(c, "__rwebDriven.late()")?;
    wait_for(c, QUIET)?;
    let shown = format!(
        "{TEXTS} === 'Grace|Ring once.' \
         && __rwebKey('window').querySelector('input').checked \
         && (document.querySelector('.rweb-notice')?.textContent ?? '') === {} \
         && history.state === null && sessionStorage.length === 0",
        json!(said)
    );
    expect(&c.evaluate(&shown, Instant::now() + WAIT)?, || {
        "the form is not as it was filled in, a notice is another, or something is still kept"
            .into()
    })?;
    // Its server hears of what it asked to hear of; nothing is submitted.
    let sent = sent(c)?;
    if sent
        .iter()
        .flat_map(|s| &s.what.1)
        .any(|w| w.ends_with("submitted"))
    {
        return Err(Error::new("it was submitted again"));
    }
    press(c, "save")?;
    outcome_text(c, "Saved.")
}

/// A page that is loaded again is a new document, and Chrome does not fill in its form.
fn started_again(c: &mut Chrome, base: &str) -> Result<()> {
    filled_in(c, base)?;
    forget(c)?;
    let before = document(c)?;
    press(c, "save")?;
    next_document(c, before, LATE)?;
    as_filled_in(c, STARTED_AGAIN)
}

/// Chrome keeps the page in memory, form and all; nothing runs it any more, so the shell loads it
/// again. The user leaves the input first: Chrome may give up a page that draws just as it goes with
/// the focus in a text input.
fn gone_back_to(c: &mut Chrome, base: &str) -> Result<()> {
    filled_in(c, base)?;
    run(c, "document.activeElement.blur()")?;
    away(c, base)?;
    expect(
        &c.evaluate("sessionStorage.length === 0", Instant::now() + WAIT)?,
        || "a page that was left wrote to the storage".into(),
    )?;
    // The page that was left is older; whoever made the load of the one that comes, it is looked at.
    let here = document(c)?;
    back(c, &format!("performance.timeOrigin > {here} && {LATE}"))?;
    as_filled_in(c, "")
}

/// The browser has a network, or none.
fn online(c: &mut Chrome, online: bool) -> Result<()> {
    let conditions = json!({
        "offline": !online,
        "latency": 0,
        "downloadThroughput": -1,
        "uploadThroughput": -1,
    });
    let method = "Network.emulateNetworkConditions";
    c.call(method, conditions, Instant::now() + WAIT).map(drop)
}

fn not_loaded_again(c: &mut Chrome, base: &str) -> Result<()> {
    filled_in(c, base)?;
    forget(c)?;
    // The server's word that it no longer has the page is in; the load it leads to finds no network.
    run(c, "__rwebDriven.hold()")?;
    press(c, "save")?;
    wait_for(c, "__rwebDriven.held.back")?;
    online(c, false)?;
    let before = document(c)?;
    let failed = run(c, "__rwebDriven.held.go()")
        .and_then(|()| next_document(c, before, "location.protocol === 'chrome-error:'"));
    online(c, true)?;
    failed?;
    // A page without the shell, then the form as anybody finds it.
    away(c, base)?;
    load(c, &format!("{base}/orders/3/delivery?late"), LATE)?;
    run(c, "__rwebDriven.late()")?;
    wait_for(c, QUIET)?;
    let shown = format!("{TEXTS} === '|' && document.querySelector('.rweb-notice') === null");
    expect(&c.evaluate(&shown, Instant::now() + WAIT)?, || {
        "another visit found what was entered".into()
    })
}
