//! The checks of a page whose logic stays on its server: the orders example with
//! `RWEB_SERVER_DRIVEN=1`, whose actions page and page about an order then have no guest module,
//! driven in Chrome by the shell.
//!
//! A script put into the page before any of its own ([`DRIVE`]) sees each request of the
//! exchange as the shell makes it, and does with its answer what a check asks for: holds it at
//! a gate the check opens, loses it, or puts other bytes in its place. On an address ending in
//! `?held` the page's stream waits at a gate too. The server is the real
//! one and gets every request, so what the page shows at the end says what became of a click
//! there. The page's long timers (an answer's time bound) pass when a check says so.

use std::time::Instant;

use serde_json::{Value, json};

use rweb_view::guest::answer::{AnswerRecord, OUTPUT};
use rweb_view::guest::{Input, decode_input, encode_batch};
use rweb_view::{BatchKind, Event, Limits, decode_events};

use super::{
    ABOUT, KEPT, Outcome, WAIT, click, cold_requests, expect, follow, leb, link_is_the_browser_s,
    outcome, text_of, wait_for,
};
use crate::chrome::Chrome;
use crate::error::{Error, Result};

/// See the module: `__rwebDriven` counts and keeps what the shell does and holds what the next
/// answers become (`fates`).
const DRIVE: &str = r#"if (/\/(actions|about)$/.test(location.pathname)) {
  const d = (window.__rwebDriven = {
    opened: 0, workers: 0, modules: 0, sent: [], fates: [], timers: new Map(), held: null,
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
  });
  window.Worker = class extends Worker {
    constructor(...a) {
      super(...a);
      d.workers++;
    }
  };
  const { compileStreaming } = WebAssembly;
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
    if (!r.headers.has('x-rweb-seq')) return send();
    const sent = { page: r.headers.get('x-rweb-page'), seq: r.headers.get('x-rweb-seq') };
    d.sent.push(sent);
    r.clone().arrayBuffer().then((b) => { sent.body = Array.from(new Uint8Array(b)); });
    const fate = d.fates.shift();
    return fate ? fate(send) : send();
  };
}"#;

/// One events request the shell made: the page's name in it, its number, and what it asked
/// for (the key of each node clicked, or [`WHOLE`]).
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
                    asked.extend(events.iter().map(|e| match e {
                        Event::Click { node } => {
                            key(node.to_string()).unwrap_or_else(|| format!("(node {node})"))
                        }
                        other => format!("({other:?})"),
                    }));
                }
                Input::Resync => asked.push(WHOLE.to_owned()),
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

/// Fails unless the page's events requests so far are `expected` (their numbers, and what they
/// asked for), all under one name.
fn exchange(c: &mut Chrome, expected: &[(&str, &[&str])]) -> Result<()> {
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
const QUIET: &str = "performance.getEntriesByName('rweb-interactive').length > 0 \
                     && __rwebDriven.timers.size === 0";

/// When the document shown now was started, which tells it from every other.
fn document(c: &mut Chrome) -> Result<f64> {
    let v = c.evaluate("performance.timeOrigin", Instant::now() + WAIT)?;
    v.as_f64()
        .ok_or(Error::new("the page has no `performance.timeOrigin`"))
}

/// Waits until a document other than `before` is shown and `ready` is true in it.
fn next_document(c: &mut Chrome, before: f64, ready: &str) -> Result<()> {
    let deadline = Instant::now() + WAIT;
    let expression = format!("performance.timeOrigin !== {before} && {ready}");
    loop {
        // Between two documents there is nothing to ask: that is "not yet".
        let seen = c.evaluate(&expression, deadline);
        if matches!(seen, Ok(Value::Bool(true))) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(Error::new(format!(
                "no other document with `{ready}` within {}s (saw {seen:?})",
                WAIT.as_secs()
            )));
        }
        std::thread::sleep(crate::chrome::POLL);
    }
}

/// Loads order `id`'s actions page and waits until it is live.
fn live(c: &mut Chrome, base: &str, id: u32) -> Result<()> {
    load(c, &format!("{base}/orders/{id}/actions"), QUIET)
}

/// Loads `url` and waits until `ready` is true in it.
fn load(c: &mut Chrome, url: &str, ready: &str) -> Result<()> {
    let before = document(c)?;
    c.navigate(url)?;
    next_document(c, before, ready)
}

fn run(c: &mut Chrome, script: &str) -> Result<()> {
    c.evaluate(&format!("{script}, true"), Instant::now() + WAIT)
        .map(drop)
}

/// Waits until the status text starts with `text`.
fn status(c: &mut Chrome, text: &str) -> Result<()> {
    let read = text_of("status");
    let starts = format!("{read}?.startsWith({}) === true", json!(text));
    wait_for(c, &starts).map_err(|e| {
        let seen = c.evaluate(&read, Instant::now() + WAIT);
        Error::new(format!("{e}; it says {seen:?}"))
    })
}

fn press(c: &mut Chrome, key: &str) -> Result<()> {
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
fn forget(c: &mut Chrome) -> Result<()> {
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

/// The page a server drives, from its load to being left.
pub fn driven(c: &mut Chrome, base: &str) -> Vec<Outcome> {
    let mut out = Vec::new();
    let loaded = [
        ("Network.enable", json!({})),
        (
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": DRIVE }),
        ),
    ]
    .into_iter()
    .try_for_each(|(method, params)| c.call(method, params, Instant::now() + WAIT).map(drop))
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

fn no_module(c: &mut Chrome, _: &str) -> Result<()> {
    let cold = cold_requests(c)?;
    // The page's own address again, for its stream; that one the shell asks for.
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
fn answer(outputs: &[Vec<u8>]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for o in outputs {
        AnswerRecord::Output(o.clone()).encode(&mut bytes);
    }
    AnswerRecord::End { busy: false }.encode(&mut bytes);
    bytes
}

fn instead(c: &mut Chrome, bytes: &[u8], ends: bool) -> Result<()> {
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
