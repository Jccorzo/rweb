//! A long answer of a page's server in the browser's own event loop: whether that draws, and takes a
//! click, before the answer is over. The page is the actions page of the orders example, driven by
//! its server; [`super::driven`] has the script that puts another answer in the place of the server's.

use std::time::Instant;

use serde_json::json;

use rweb_view::guest::answer::AnswerRecord;
use rweb_view::guest::encode_batch;
use rweb_view::{BatchKind, encode, parse_ops};

use super::driven::{QUIET, answer, exchange, instead, live, press, run, scripted, status};
use super::{Outcome, WAIT, expect, outcome, text_of, wait_for};
use crate::chrome::Chrome;
use crate::error::{Error, Result};

/// What the page says after its status while the long answer goes on.
const SO_FAR: &str = " so far ";

/// The next answer is the server's own with the outputs `first`, and then `one` and `other` by turns,
/// before it: each is there when it is asked for. That goes on until a frame of the browser shows
/// that part of the answer is in the page (`__rwebTurns.frame`), in which the page's button is
/// clicked; or until there were so many that no browser takes them all before it draws, unless it
/// cannot draw.
const UNTIL_DRAWN: &str = r#"(([first, one, other], soFar) => {
  const key = (k) => document.querySelector(`[data-rweb-id="${k}"]`);
  const seen = (window.__rwebTurns = { frame: null });
  let outputs = 0;
  const frame = () => {
    const text = key('status').textContent;
    if (!text.includes(soFar)) return requestAnimationFrame(frame);
    if (outputs === MOST) return;
    seen.frame = text;
    key('refresh').click();
  };
  const MOST = 20_000;
  __rwebDriven.fates.push(async (send) => {
    const last = new Uint8Array(await (await send()).arrayBuffer());
    requestAnimationFrame(frame);
    const body = new ReadableStream({
      pull(c) {
        if (seen.frame === null && outputs < MOST) {
          c.enqueue(Uint8Array.from(outputs === 0 ? first : outputs % 2 ? one : other));
          outputs++;
        } else {
          c.enqueue(last);
          c.close();
        }
      },
    });
    return new Response(body, { headers: { 'content-type': 'application/x-rweb-output' } });
  });
})"#;

/// In a tab behind another the browser draws no frame and has the page's timers wait. (The time bound
/// of an answer is the check's own already: [`super::driven`].)
const BEHIND: &str = "(() => {
  const { setTimeout } = window;
  window.setTimeout = (fire, ms, ...a) => ms >= 10_000 ? setTimeout(fire, ms, ...a) : 0;
  window.requestAnimationFrame = () => 0;
  __rwebDriven.shown(false);
})()";

/// The checks of a long answer.
pub fn turns(c: &mut Chrome, base: &str) -> Vec<Outcome> {
    if let Err(e) = scripted(c) {
        return vec![outcome("a long answer is taken in turns", Err(e))];
    }
    vec![
        outcome(
            "while a long answer goes on, the browser draws what is there and takes a click, which \
             goes up after it",
            drawn(c, base),
        ),
        outcome(
            "a long answer goes on in a tab behind another, with no frame and no timer",
            behind(c, base),
        ),
    ]
}

/// Outputs that say `n` after the page's status, for each `n` of `says`; the first adds the text.
fn outputs(c: &mut Chrome, says: &[u32]) -> Result<Vec<Vec<u8>>> {
    // One the page's server never gives to a node.
    const TEXT: u32 = 1_000_000;
    let status = "document.querySelector('[data-rweb-id=\"status\"]').dataset.rwebNode";
    let status = c.evaluate(status, Instant::now() + WAIT)?;
    let status = status.as_str().unwrap_or_default();
    let adds = format!("create {TEXT} text\ninsert {status} 1 {TEXT}\n");
    let output = |(i, n): (usize, &u32)| {
        let ops = format!(
            "{}text {TEXT} \"{SO_FAR}{n}\"",
            if i == 0 { &adds } else { "" }
        );
        let ops = parse_ops(&ops).map_err(|e| Error::new(format!("{e}: {ops}")))?;
        let mut out = Vec::new();
        encode_batch(&mut out, BatchKind::Patch, &encode(&ops));
        Ok(out)
    };
    says.iter().enumerate().map(output).collect()
}

fn drawn(c: &mut Chrome, base: &str) -> Result<()> {
    live(c, base, 2)?;
    let mut records = Vec::new();
    for o in outputs(c, &[1, 2, 3])? {
        let mut record = Vec::new();
        AnswerRecord::Output(o).encode(&mut record);
        records.push(record);
    }
    run(
        c,
        &format!("{UNTIL_DRAWN}({}, {})", json!(records), json!(SO_FAR)),
    )?;
    press(c, "refresh")?;
    status(c, "Grace: ")?;
    wait_for(c, QUIET)?;
    let frame = c.evaluate("__rwebTurns.frame", Instant::now() + WAIT)?;
    expect(&json!(frame.is_string()), || {
        "no frame was drawn before the answer was over".into()
    })?;
    exchange(c, &[("1", &["refresh"]), ("2", &["refresh"])])
}

fn behind(c: &mut Chrome, base: &str) -> Result<()> {
    live(c, base, 2)?;
    let outputs = outputs(c, &[1, 2, 3, 4])?;
    instead(c, &answer(&outputs), true)?;
    run(c, BEHIND)?;
    press(c, "refresh")?;
    let last = json!(format!("{SO_FAR}4"));
    wait_for(c, &format!("{}.endsWith({last})", text_of("status")))?;
    wait_for(c, QUIET)?;
    exchange(c, &[("1", &["refresh"])])
}
