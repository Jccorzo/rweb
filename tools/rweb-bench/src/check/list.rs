//! The checks of a long list: the orders example's archive in Chrome, scrolled as a person
//! scrolls it, run by its guest ([`list`]) and by its server ([`driven()`]), and without scripts
//! ([`plain`]).

use std::time::Instant;

use serde_json::{Value, json};

use super::{ARCHIVE, Outcome, WAIT, click, driven, expect, follow, load, outcome, wait_for};
use crate::chrome::Chrome;
use crate::error::{Error, Result};

/// Reads the list: the rows it holds, those in the window, and whether those fill it, one after
/// another. And says whether the browser rests: it scrolls nothing now, nor two frames later, when
/// the shell scrolled by what it had kept back. Now and then Chrome does not say that it is done
/// (seen where a key took it to the end of the list, which then turned out shorter): it is, too,
/// once it told of no scrolling for twice as long as the shell waits for that (`DONE_AFTER_MS` in
/// `boot.js`) and until it draws next, as the shell takes it.
const READ: &str = r#"let scrolls = false;
let silent;
const done = () => {
  clearTimeout(silent);
  scrolls = false;
};
addEventListener('scroll', () => {
  clearTimeout(silent);
  scrolls = true;
  const silence = setTimeout(() => {
    requestAnimationFrame(() => {
      if (silent === silence) done();
    });
  }, 300);
  silent = silence;
}, { capture: true });
addEventListener('scrollend', done, { capture: true });
window.__rwebRests = () => !scrolls && new Promise((done) =>
  requestAnimationFrame(() => requestAnimationFrame(() => done(!scrolls))));
window.__rwebList = () => {
  const list = document.querySelector('[data-rweb-id="orders"]');
  const rows = [...list.children].filter((e) => e.hasAttribute('aria-posinset')).map((e) => {
    const r = e.getBoundingClientRect();
    return { row: Number(e.getAttribute('aria-posinset')), top: r.top, bottom: r.bottom };
  });
  const seen = rows.filter((r) => r.bottom > 0 && r.top < innerHeight);
  const joined = seen.every((r, i) => i === 0
    || (r.row === seen[i - 1].row + 1 && Math.abs(r.top - seen[i - 1].bottom) < 1));
  const all = list.getBoundingClientRect();
  const full = seen.length > 0 && joined
    && seen[0].top <= Math.max(0, all.top) + 1
    && seen.at(-1).bottom >= Math.min(innerHeight, all.bottom) - 1;
  return {
    held: [rows[0].row, rows.at(-1).row, rows.length], seen, full, height: all.height,
    rest: getComputedStyle(list.lastElementChild).visibility,
  };
};"#;

/// What [`READ`] says now.
fn read(c: &mut Chrome) -> Result<Value> {
    let seen = c.evaluate("JSON.stringify(__rwebList())", Instant::now() + WAIT)?;
    Ok(serde_json::from_str(seen.as_str().unwrap_or("{}"))?)
}

fn number(v: &Value) -> f64 {
    v.as_f64().unwrap_or(f64::NAN)
}

/// Waits until the window is full of rows, and reads the list.
fn full(c: &mut Chrome) -> Result<Value> {
    wait_for(c, "__rwebList().full").map_err(|e| {
        let seen = read(c);
        Error::new(format!("{e}; it shows {seen:?}"))
    })?;
    read(c)
}

fn run(c: &mut Chrome, script: &str) -> Result<()> {
    c.evaluate(&format!("{script}, true"), Instant::now() + WAIT)
        .map(drop)
}

/// The page is as the server wrote it, with room for the rows that are not there (as high as the
/// list says; those it holds may be less high), and does not say any more that they are missing.
fn taken_over(c: &mut Chrome) -> Result<()> {
    wait_for(c, "__rwebList().rest === 'hidden'")?;
    expect(
        &c.evaluate(
            "document.querySelector('main [data-rweb-node]') === __rwebCheck.root \
             && document.querySelector('.rweb-notice') === null \
             && __rwebList().height > 11_900 * 42",
            Instant::now() + WAIT,
        )?,
        || "the frame was rebuilt, or there is no room for all rows".into(),
    )
}

/// Far down, the rows of the place are drawn; a little further, more of them come and others go,
/// and what is seen moves by what was scrolled and no more.
fn scrolled(c: &mut Chrome) -> Result<()> {
    run(c, "scrollTo(0, 250_000)")?;
    let there = full(c)?;
    let holds = there["held"][2].as_u64();
    if holds.is_none_or(|n| n >= 200) {
        return Err(Error::new(format!("it holds {holds:?} rows")));
    }
    let seen = there["seen"].as_array().and_then(|s| s.last()).cloned();
    let last = seen.ok_or(Error::new("no row is seen"))?;
    run(c, "scrollBy(0, innerHeight)")?;
    let first = &there["held"][0];
    wait_for(c, &format!("__rwebList().held[0] !== {first}"))?;
    full(c)?;
    let moved = c.evaluate(
        &format!(
            "innerHeight + document.querySelector('[data-rweb-id=\"orders\"] > \
             [aria-posinset=\"{}\"]').getBoundingClientRect().top - {}",
            last["row"], last["top"],
        ),
        Instant::now() + WAIT,
    )?;
    if number(&moved).abs() < 1.0 {
        Ok(())
    } else {
        Err(Error::new(format!("what was seen moved by {moved} more")))
    }
}

/// End shows the last row, and Home the first. The next key is pressed once the browser rests: on
/// any page it may not take one it gets while it stops.
fn keys(c: &mut Chrome) -> Result<()> {
    for (key, code, row) in [("End", 35, 12_000), ("Home", 36, 1)] {
        for kind in ["rawKeyDown", "keyUp"] {
            c.call(
                "Input.dispatchKeyEvent",
                json!({ "type": kind, "key": key, "code": key, "windowsVirtualKeyCode": code }),
                Instant::now() + WAIT,
            )?;
        }
        wait_for(
            c,
            &format!(
                "__rwebList().held.includes({row}) && __rwebList().full \
                 && __rwebList().seen.length > 0 && __rwebRests()"
            ),
        )?;
    }
    wait_for(c, "scrollY === 0")
}

/// The link of a row that was not in the server's HTML leads to its order.
fn row_link(c: &mut Chrome) -> Result<()> {
    run(c, "scrollTo(0, 100_000)")?;
    let there = full(c)?;
    let row = there["seen"][2]["row"].as_u64().unwrap_or(0);
    let number = 12_001 - row;
    follow(
        c,
        &format!("order-{number}"),
        &format!("{ARCHIVE}/{number}"),
    )
}

type Check = fn(&mut Chrome) -> Result<()>;

/// [`READ`] in every document from now on.
fn readable(c: &mut Chrome) -> Result<()> {
    c.call(
        "Page.addScriptToEvaluateOnNewDocument",
        json!({ "source": READ }),
        Instant::now() + WAIT,
    )
    .map(drop)
}

/// The archive, run by its guest.
pub fn list(c: &mut Chrome, base: &str) -> Vec<Outcome> {
    let opened = readable(c)
        .and_then(|()| load(c, &format!("{base}{ARCHIVE}"), WAIT))
        .and_then(|()| {
            wait_for(
                c,
                "performance.getEntriesByName('rweb-interactive').length > 0",
            )
        });
    let checks: [(&'static str, Check); 4] = [
        (
            "a long list is taken over as the server wrote it, with room for the rows not there",
            taken_over,
        ),
        (
            "scrolled, it draws the rows of the place, and what is seen stays where it is",
            scrolled,
        ),
        ("End and Home show its last row and its first", keys),
        ("a link in a row drawn since is followed", row_link),
    ];
    all(c, "the page with a long list loads", opened, checks)
}

/// The archive, driven by its server.
pub fn driven(c: &mut Chrome, base: &str) -> Vec<Outcome> {
    let opened = readable(c)
        .and_then(|()| driven::scripted(c))
        .and_then(|()| driven::load(c, &format!("{base}{ARCHIVE}"), driven::QUIET));
    let checks: [(&'static str, Check); 6] = [
        (
            "a long list its server drives is taken over with room for the rows not there",
            taken_over,
        ),
        (
            "scrolled, its server sends the rows of the place, and what is seen stays",
            scrolled,
        ),
        ("End and Home show its last row and its first", keys),
        (
            "scrolled on while an answer is held it shows empty room, and asks once more, for the \
             last place",
            held,
        ),
        (
            "loaded again far down, since its server lost it, it is where it was",
            loaded_again,
        ),
        ("a link in a row its server sent is followed", row_link),
    ];
    all(
        c,
        "a page with a long list its server drives loads",
        opened,
        checks,
    )
}

fn all<const N: usize>(
    c: &mut Chrome,
    loads: &'static str,
    opened: Result<()>,
    checks: [(&'static str, Check); N],
) -> Vec<Outcome> {
    let ok = opened.is_ok();
    let mut out = vec![outcome(loads, opened)];
    if ok {
        for (name, check) in checks {
            out.push(outcome(name, check(c)));
        }
    }
    out
}

fn held(c: &mut Chrome) -> Result<()> {
    wait_for(c, driven::QUIET)?;
    let before = driven::requests(c)?;
    run(c, "__rwebDriven.hold(), scrollTo(0, 60_000)")?;
    wait_for(c, "__rwebDriven.held.back")?;
    for y in [120_000, 180_000, 300_000] {
        run(c, &format!("scrollTo(0, {y})"))?;
        // Two frames: the shell looked at the first.
        wait_for(
            c,
            "new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(() => \
             done(__rwebList().seen.length === 0))))",
        )?;
    }
    run(c, "__rwebDriven.held.go()")?;
    full(c)?;
    wait_for(c, driven::QUIET)?;
    let made = driven::requests(c)? - before;
    if made == 2 {
        Ok(())
    } else {
        Err(Error::new(format!("it asked {made} times, not twice")))
    }
}

/// The row the user reads is where it was, in the document that comes when the server no longer has
/// the page, and stays there once the browser is done with what it restores itself.
fn loaded_again(c: &mut Chrome) -> Result<()> {
    run(c, "scrollTo(0, 250_000)")?;
    full(c)?;
    // At rest it has looked, and asks for nothing more by itself.
    wait_for(c, "__rwebRests()")?;
    wait_for(c, driven::QUIET)?;
    let made = driven::requests(c)?;
    run(c, "__rwebDriven.hold()")?;
    driven::forget(c)?;
    // The rows it asks for further down are what the server no longer has the page for. How far
    // down that is depends on those it holds.
    let mut steps = 0;
    while driven::requests(c)? == made {
        if steps == 100 {
            let seen = read(c)?;
            return Err(Error::new(format!("it asks for no rows; it shows {seen}")));
        }
        steps += 1;
        run(c, "scrollBy(0, 100)")?;
        wait_for(c, "__rwebRests()")?;
    }
    wait_for(c, "__rwebDriven.held.back")?;
    let there = full(c)?;
    let seen = there["seen"].as_array().map_or(&[][..], Vec::as_slice);
    let reads = &seen[seen.len() / 2];
    let before = driven::document(c)?;
    run(c, "__rwebDriven.held.go()")?;
    let ready = format!("{} && __rwebList().full && __rwebRests()", driven::QUIET);
    driven::next_document(c, before, &ready)?;
    let top = c.evaluate(
        &format!(
            "document.querySelector('[data-rweb-id=\"orders\"] > [aria-posinset=\"{}\"]')\
             ?.getBoundingClientRect().top",
            reads["row"],
        ),
        Instant::now() + WAIT,
    )?;
    // Each time the shell scrolls, the browser leaves out what is less than a pixel.
    if (number(&top) - number(&reads["top"])).abs() < 2.0 {
        return Ok(());
    }
    let seen = read(c)?;
    Err(Error::new(format!(
        "{reads} is at {top} now; it shows {seen}"
    )))
}

/// The archive of a server without the shell's files, so without scripts: its first rows, that
/// they are not all, and the way to the others.
pub fn plain(c: &mut Chrome, base: &str) -> Outcome {
    outcome(
        "without scripts a long list says that it is not all there, and leads to the rest",
        (|| {
            readable(c)?;
            load(c, &format!("{base}{ARCHIVE}"), WAIT)?;
            expect(
                &c.evaluate(
                    "document.scripts.length === 0 && __rwebList().rest === 'visible' \
                     && __rwebList().held[2] === 50 && __rwebList().height < 50 * 100 \
                     && document.querySelector('[data-rweb-id=\"orders\"]').lastElementChild \
                        .textContent.startsWith('12000 in all. Not all of them are shown here.')",
                    Instant::now() + WAIT,
                )?,
                || "it looks as if it were all, or leaves room for nothing".into(),
            )?;
            let before = driven::document(c)?;
            click(c, "[data-rweb-id=\"orders\"] > :last-child a")?;
            driven::next_document(
                c,
                before,
                &format!(
                    "location.pathname === '{ARCHIVE}/pages/1' \
                     && document.querySelector('a[href=\"{ARCHIVE}/pages/2\"]') !== null"
                ),
            )
        })(),
    )
}
