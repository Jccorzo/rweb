//! The checks of what a page shows over itself and of its timers (`docs/VIEW.md`, section 18, and
//! `docs/GUEST.md`, section 4), on the example's page of an order's shipping: a menu walked with the
//! keys, the dialog an item of it opens, words beside a button, tooltips, and two timers.
//! [`overlays`] takes the page as its guest runs it and as its server drives it; [`plain`] without
//! scripts.
//!
//! A timer's time passes when a check says so: [`CLOCK`], put into the page before any of its own
//! scripts, is the clock the shell reads and has the timers it runs. It says too whether anybody
//! sees the page, since a browser without a window has no tab to put in front of another.

use std::time::{Duration, Instant};

use serde_json::json;

use super::behaviours::{no_request, says, stroke};
use super::{Outcome, WAIT, click, driven, expect, load, outcome, wait_for};
use crate::chrome::Chrome;
use crate::error::{Error, Result};

const PAGE: &str = "/orders/1/shipping";

/// See the module. `pass(ms)` moves the clock on and runs what is due then; `see(false)` puts the
/// page out of sight. A timer is a number, as the browser's are, and none of the browser's own.
/// `__rwebOver()` says which of the page's dialog, menu and words are open, and
/// what has the focus.
const CLOCK: &str = r#"if (location.pathname.endsWith('/shipping')) {
  window.__rwebKey = (key) => document.querySelector(`[data-rweb-id="${key}"]`);
  const { setTimeout, clearTimeout } = window;
  const timers = new Map();
  let now = 0;
  let last = 0;
  let seen = 'visible';
  performance.now = () => now;
  Object.defineProperty(document, 'visibilityState', { get: () => seen });
  window.setTimeout = (fire, ms, ...a) => {
    if (!(ms > 0 && ms <= 4000)) return setTimeout(fire, ms, ...a);
    const id = --last;
    timers.set(id, { due: now + ms, fire });
    return id;
  };
  window.clearTimeout = (id) => timers.delete(id) || clearTimeout(id);
  window.__rwebPass = (ms) => {
    now += ms;
    for (const [id, { due, fire }] of [...timers]) {
      if (due > now) continue;
      timers.delete(id);
      fire();
    }
  };
  window.__rwebSee = (yes) => {
    seen = yes ? 'visible' : 'hidden';
    document.dispatchEvent(new Event('visibilitychange'));
  };
  window.__rwebOver = () => {
    const open = ['choices', 'carrier', 'sure']
      .filter((key) => __rwebKey(key).matches(':modal, :popover-open'));
    const focus = document.activeElement?.closest('[data-rweb-id]')?.dataset.rwebId ?? '';
    return `${open} ${focus}`;
  };
}"#;

/// The page, run by its guest or, with `by_server`, driven by its server.
pub fn overlays(c: &mut Chrome, base: &str, guard: Duration, by_server: bool) -> Vec<Outcome> {
    let name = |guest, server| if by_server { server } else { guest };
    let mut out = Vec::new();
    let loaded = open(c, base, guard, by_server);
    let loaded_ok = loaded.is_ok();
    out.push(outcome(
        name(
            "a page with a dialog, a menu and a popover is taken over as the server wrote it, with \
             none of them in sight",
            "such a page its server drives goes live as the server wrote it, with none in sight",
        ),
        loaded,
    ));
    if !loaded_ok {
        return out;
    }
    let checks: [(&'static str, Check); 6] = [
        (
            name(
                "a menu opens beside its button, is walked with the arrows, Home, End and letters, \
                 and closes on Escape and on a press outside, with no request",
                "its menu opens, is walked and closes, with no request",
            ),
            menu,
        ),
        (
            name(
                "a dialog opens over the page, keeps the focus and every press, and gives the focus \
                 back when it closes, with no request",
                "its dialog opens and closes and gives the focus back, with no request",
            ),
            dialog,
        ),
        (
            name(
                "a popover opens beside its anchor, leaves the focus, and closes on a press outside",
                "its popover opens beside its anchor and closes on a press outside",
            ),
            popover,
        ),
        (
            name(
                "a tooltip is its button's title, and in sight while the keyboard is on the button, \
                 not cut off in a menu",
                "its tooltips are in sight while the keyboard is on their buttons",
            ),
            tooltips,
        ),
        (
            name(
                "an item of a menu does what it does, closes it, and what the page says of it goes \
                 when its timer comes",
                "an item of its menu tells its server, which a timer calls again",
            ),
            item,
        ),
        (
            name(
                "a timer calls the page each time it comes, not while nobody sees the page, and once \
                 when somebody does again",
                "its timers call its server, not while nobody sees the page, and once after",
            ),
            timers,
        ),
    ];
    for (name, check) in checks {
        out.push(outcome(name, check(c)));
    }
    if by_server {
        // The answers to the timer that was stopped, and to its stop, go up by themselves.
        let heard: [(&str, &[&str]); 8] = [
            ("1", &["hold"]),
            ("2", &["timer 1", "timer 1 ok"]),
            ("3", &["follow"]),
            ("4", &["timer 2"]),
            ("5", &["timer 2"]),
            ("6", &["timer 2"]),
            ("7", &["follow"]),
            ("8", &["timer 2 ok", "timer 3 ok"]),
        ];
        out.push(outcome(
            "its server heard of the clicks and the timers, and of nothing else",
            driven::exchange(c, &heard),
        ));
    }
    out
}

type Check = fn(&mut Chrome) -> Result<()>;

fn run(c: &mut Chrome, script: &str) -> Result<()> {
    c.evaluate(&format!("{script}, true"), Instant::now() + WAIT)
        .map(drop)
}

/// Loads the page and waits until it is interactive.
fn open(c: &mut Chrome, base: &str, guard: Duration, by_server: bool) -> Result<()> {
    c.call("Network.enable", json!({}), Instant::now() + WAIT)?;
    c.keep_events("Network.");
    if by_server {
        driven::scripted(c)?;
    }
    c.call(
        "Page.addScriptToEvaluateOnNewDocument",
        json!({ "source": CLOCK }),
        Instant::now() + WAIT,
    )?;
    load(c, &format!("{base}{PAGE}"), guard)?;
    wait_for(
        c,
        "performance.getEntriesByName('rweb-interactive').length > 0",
    )?;
    expect(
        &c.evaluate(
            "document.querySelector('main [data-rweb-node]') === __rwebCheck.root \
             && __rwebCheck.text.includes('Send the parcel back?') \
             && document.querySelector('.rweb-notice') === null \
             && ['choices', 'carrier', 'sure'] \
               .every((key) => __rwebKey(key).getClientRects().length === 0)",
            Instant::now() + WAIT,
        )?,
        || "the frame was rebuilt, lacks a text, or something is open".into(),
    )?;
    // What follows counts requests from here.
    c.take_events();
    Ok(())
}

/// Waits until exactly `open` is, and the node `focus` has the focus.
fn is_over(c: &mut Chrome, open: &str, focus: &str) -> Result<()> {
    let expected = format!("{open} {focus}");
    wait_for(c, &format!("__rwebOver() === '{expected}'")).map_err(|e| {
        let seen = c.evaluate("__rwebOver()", Instant::now() + WAIT);
        Error::new(format!("{e}; it is {seen:?}"))
    })
}

/// Presses a key that types nothing.
fn key(c: &mut Chrome, name: &str) -> Result<()> {
    let code = match name {
        "Tab" => 9,
        "Enter" => 13,
        "Escape" => 27,
        "End" => 35,
        "Home" => 36,
        "ArrowUp" => 38,
        _ => 40,
    };
    let text = if name == "Enter" { "\r" } else { "" };
    stroke(c, (name, code, text), 0, 0)
}

/// Presses the mouse on the page's title, which does nothing by itself.
fn press_outside(c: &mut Chrome) -> Result<()> {
    click(c, "[data-rweb-id=\"title\"]")
}

fn menu(c: &mut Chrome) -> Result<()> {
    click(c, "[data-rweb-id=\"more\"]")?;
    is_over(c, "choices", "hold")?;
    expect(
        &c.evaluate(
            "(() => { const [more, menu] = [__rwebKey('more'), __rwebKey('choices')]; \
             const [a, b] = [more, menu].map((e) => e.getBoundingClientRect()); \
             const roles = ['hold', 'return', 'tell', 'order'].map((key) => \
               (__rwebKey(key).querySelector('input') ?? __rwebKey(key)).getAttribute('role')); \
             return menu.getAttribute('role') === 'menu' \
             && more.getAttribute('aria-haspopup') === 'menu' \
             && more.getAttribute('aria-expanded') === 'true' \
             && more.getAttribute('aria-controls') === menu.id \
             && roles.join() === 'menuitem,menuitem,menuitemcheckbox,menuitem' \
             && Math.abs(a.left - b.left) < 1 && Math.abs(a.bottom - b.top) < 1; })()",
            Instant::now() + WAIT,
        )?,
        || "it is not below its button, or not named as a menu".into(),
    )?;
    for (name, to) in [
        ("ArrowUp", "order"),
        ("ArrowDown", "hold"),
        ("End", "order"),
        ("Home", "hold"),
    ] {
        key(c, name)?;
        is_over(c, "choices", to)?;
    }
    // The next that begins with it, round the end.
    for to in ["return", "order", "return"] {
        stroke(c, ("s", 83, "s"), 0, 0)?;
        is_over(c, "choices", to)?;
    }
    key(c, "Escape")?;
    is_over(c, "", "more")?;
    click(c, "[data-rweb-id=\"more\"]")?;
    is_over(c, "choices", "hold")?;
    press_outside(c)?;
    wait_for(c, "__rwebOver().startsWith(' ')")?;
    no_request(c)
}

fn dialog(c: &mut Chrome) -> Result<()> {
    let ask = |c: &mut Chrome| {
        run(c, "__rwebKey('more').focus()")?;
        key(c, "Enter")?;
        is_over(c, "choices", "hold")?;
        key(c, "ArrowDown")?;
        key(c, "Enter")?;
        is_over(c, "sure", "keep")
    };
    ask(c)?;
    expect(
        &c.evaluate(
            "(() => { const dialog = __rwebKey('sure'); \
             const at = (e) => { const r = e.getBoundingClientRect(); \
               return document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2); }; \
             const r = dialog.getBoundingClientRect(); \
             const w = document.documentElement; \
             const inside = dialog.contains(at(__rwebKey('keep'))); \
             const under = ['more', 'follow', 'title'].map(__rwebKey).map(at); \
             __rwebKey('follow').focus(); \
             return dialog.localName === 'dialog' && dialog.matches(':modal') \
             && dialog.getAttribute('aria-label') === 'Send the parcel back?' \
             && inside && under.every((e) => e === dialog || !w.contains(e) || e === w) \
             && document.activeElement === __rwebKey('keep') \
             && Math.abs(r.left + r.right - w.clientWidth) < 2 \
             && Math.abs(r.top + r.bottom - w.clientHeight) < 2; })()",
            Instant::now() + WAIT,
        )?,
        || "it is not in the middle, or the page under it can be used".into(),
    )?;
    key(c, "Tab")?;
    is_over(c, "sure", "back")?;
    // A press beside it does nothing.
    press_outside(c)?;
    is_over(c, "sure", "back")?;
    key(c, "Escape")?;
    is_over(c, "", "more")?;
    // Opened again, and closed by its button.
    ask(c)?;
    key(c, "Enter")?;
    is_over(c, "", "more")?;
    no_request(c)
}

fn popover(c: &mut Chrome) -> Result<()> {
    click(c, "[data-rweb-id=\"who\"]")?;
    is_over(c, "carrier", "who")?;
    expect(
        &c.evaluate(
            "(() => { const [a, b] = ['who', 'carrier'] \
               .map((key) => __rwebKey(key).getBoundingClientRect()); \
             return Math.abs(a.right - b.left) < 1 && Math.abs(a.top - b.top) < 1; })()",
            Instant::now() + WAIT,
        )?,
        || "it is not beside its button".into(),
    )?;
    press_outside(c)?;
    wait_for(c, "__rwebOver().startsWith(' ')")?;
    // Its own button closes it as it opened it.
    click(c, "[data-rweb-id=\"who\"]")?;
    is_over(c, "carrier", "who")?;
    click(c, "[data-rweb-id=\"who\"]")?;
    is_over(c, "", "who")?;
    no_request(c)
}

fn tooltips(c: &mut Chrome) -> Result<()> {
    // Where the text of the button's tooltip is drawn, if it is.
    let seen = |key: &str| {
        format!(
            "(() => {{ const button = __rwebKey('{key}'); \
             const drawn = getComputedStyle(button, '::after'); \
             return drawn.content.includes(button.title) && button.title.length > 10 \
               ? drawn.position : 'none'; }})()"
        )
    };
    let is =
        |c: &mut Chrome, key: &str, how: &str| wait_for(c, &format!("{} === '{how}'", seen(key)));
    click(c, "[data-rweb-id=\"title\"]")?;
    is(c, "follow", "none")?;
    run(c, "__rwebKey('who').focus()")?;
    key(c, "Tab")?;
    is_over(c, "", "follow")?;
    is(c, "follow", "absolute")?;
    run(c, "__rwebKey('more').focus()")?;
    is(c, "follow", "none")?;
    key(c, "Enter")?;
    is_over(c, "choices", "hold")?;
    is(c, "hold", "static")?;
    key(c, "ArrowDown")?;
    is(c, "hold", "none")?;
    key(c, "Escape")?;
    is_over(c, "", "more")?;
    no_request(c)
}

fn pass(c: &mut Chrome, ms: u32) -> Result<()> {
    run(c, &format!("__rwebPass({ms})"))
}

fn item(c: &mut Chrome) -> Result<()> {
    says(c, "place", "It is on its way to you.")?;
    click(c, "[data-rweb-id=\"more\"]")?;
    is_over(c, "choices", "hold")?;
    key(c, "Enter")?;
    is_over(c, "", "more")?;
    says(c, "place", "It is held at the river depot.")?;
    says(c, "said", "The depot keeps it for a week.")?;
    pass(c, 3999)?;
    says(c, "said", "The depot keeps it for a week.")?;
    pass(c, 1)?;
    says(c, "said", "")
}

fn timers(c: &mut Chrome) -> Result<()> {
    says(c, "followed", "Followed for 0 s.")?;
    click(c, "[data-rweb-id=\"follow\"]")?;
    says(c, "follow", "Stop following it")?;
    for s in 1..=2 {
        pass(c, 1000)?;
        says(c, "followed", &format!("Followed for {s} s."))?;
    }
    // What is on its way is in before the page is out of sight.
    no_request_after(c, |c| {
        run(c, "__rwebSee(false)")?;
        for _ in 0..5 {
            pass(c, 1000)?;
        }
        says(c, "followed", "Followed for 2 s.")
    })?;
    run(c, "__rwebSee(true)")?;
    says(c, "followed", "Followed for 3 s.")?;
    click(c, "[data-rweb-id=\"follow\"]")?;
    says(c, "follow", "Follow it")?;
    for _ in 0..3 {
        pass(c, 1000)?;
    }
    says(c, "followed", "Followed for 3 s.")
}

/// Fails when the page makes a request during `f`.
fn no_request_after(c: &mut Chrome, f: impl FnOnce(&mut Chrome) -> Result<()>) -> Result<()> {
    c.take_events();
    f(c)?;
    no_request(c)
}

/// The page of a server without the shell's files, so without scripts.
pub fn plain(c: &mut Chrome, base: &str, guard: Duration) -> Outcome {
    outcome(
        "without scripts what a dialog, a menu and a popover hold is in the page, in order",
        (|| {
            load(c, &format!("{base}{PAGE}"), guard)?;
            expect(
                &c.evaluate(
                    "(() => { const at = (key) => \
                       document.querySelector(`[data-rweb-id=\"${key}\"]`).getBoundingClientRect(); \
                     const [said, menu, words, dialog] = \
                       ['said', 'choices', 'carrier', 'sure'].map(at); \
                     return document.scripts.length === 0 && menu.height > 0 && words.height > 0 \
                     && dialog.height > 0 && said.bottom <= menu.top && menu.bottom <= words.top \
                     && words.bottom <= dialog.top; })()",
                    Instant::now() + WAIT,
                )?,
                || "it has a script, or something is hidden or over something else".into(),
            )
        })(),
    )
}
