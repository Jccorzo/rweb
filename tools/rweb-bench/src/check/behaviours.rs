//! The checks of what a page declares and the browser carries out by itself
//! (`docs/VIEW.md`, section 17), on the example's page of an order's items: how a node looks
//! under the pointer, pressed, focused and disabled, what a disclosure shows and hides, one
//! report once the user paused, and the keys of its buttons. [`behaviours`] takes the page as
//! its guest runs it and as its server drives it; [`plain`] without scripts.
//!
//! The quiet time passes when a check says so: [`CLOCK`], put into the page before any of its
//! own scripts, is the clock the shell reads and has its short timers.

use std::time::{Duration, Instant};

use serde_json::json;

use super::{
    Outcome, WAIT, click, driven, expect, load, outcome, press, requests, text_of, type_text,
    wait_for,
};
use crate::chrome::Chrome;
use crate::error::{Error, Result};

const PAGE: &str = "/orders/1/items";

/// See the module. `pass(ms)` moves the clock on and runs what is due then. A timer is a number, as
/// the browser's are, and none of the browser's own.
const CLOCK: &str = r#"if (location.pathname.endsWith('/items')) {
  window.__rwebKey = (key) => document.querySelector(`[data-rweb-id="${key}"]`);
  const { setTimeout, clearTimeout } = window;
  const timers = new Map();
  let now = 0;
  let last = 0;
  performance.now = () => now;
  window.setTimeout = (fire, ms, ...a) => {
    if (!(ms > 0 && ms <= 300)) return setTimeout(fire, ms, ...a);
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
}"#;

/// The page, run by its guest or, with `by_server`, driven by its server.
pub fn behaviours(c: &mut Chrome, base: &str, guard: Duration, by_server: bool) -> Vec<Outcome> {
    let name = |guest, server| if by_server { server } else { guest };
    let mut out = Vec::new();
    let loaded = open(c, base, guard, by_server);
    let loaded_ok = loaded.is_ok();
    out.push(outcome(
        name(
            "a page that declares behaviours is taken over as the server wrote it, and what its \
             disclosure hides is then hidden",
            "such a page its server drives goes live as the server wrote it",
        ),
        loaded,
    ));
    if !loaded_ok {
        return out;
    }
    let checks: [(&'static str, Check); 4] = [
        (
            name(
                "a node looks as it declares under the pointer, pressed and focused, with no \
                 request",
                "its nodes look as declared under the pointer, pressed and focused, with no \
                 request",
            ),
            looks,
        ),
        (
            name(
                "a disclosure opens and closes by mouse, Enter and Space, with no request",
                "its disclosure opens and closes by mouse, Enter and Space, with no request",
            ),
            disclosure,
        ),
        (
            name(
                "a text input with a quiet time sends one report, once the user paused",
                "its text input sends its server one report, once the user paused",
            ),
            quiet,
        ),
        (
            name(
                "a key clicks its button once, only one that types nothing does where the user \
                 types, and a key of the browser's is left to it",
                "its keys click their buttons, and a key of the browser's is left to it",
            ),
            keys,
        ),
    ];
    for (name, check) in checks {
        out.push(outcome(name, check(c)));
    }
    if by_server {
        let heard: [(&str, &[&str]); 4] = [
            ("1", &["find: cup"]),
            ("2", &["pack"]),
            ("3", &["pack"]),
            ("4", &["pack-all"]),
        ];
        out.push(outcome(
            "its server heard of the report and of the clicks, and of nothing else",
            driven::exchange(c, &heard),
        ));
    }
    out
}

type Check = fn(&mut Chrome) -> Result<()>;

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
             && __rwebCheck.text.includes('Keep the box.') \
             && document.querySelector('.rweb-notice') === null \
             && __rwebKey('returns').hidden",
            Instant::now() + WAIT,
        )?,
        || "the frame was rebuilt, lacks a text, or the disclosure's is in sight".into(),
    )?;
    // What follows counts requests from here.
    c.take_events();
    Ok(())
}

/// Fails when the page made a request since the last look.
pub(super) fn no_request(c: &mut Chrome) -> Result<()> {
    // The log is in order: what this asks is after every request the page made before.
    c.evaluate("1", Instant::now() + WAIT)?;
    let made = requests(&c.take_events().0);
    if made.is_empty() {
        Ok(())
    } else {
        Err(Error::new(format!("it asked for {made:?}")))
    }
}

/// Moves the mouse to the middle of the node `key`, or into the page's corner.
fn point(c: &mut Chrome, key: Option<&str>) -> Result<(f64, f64)> {
    let at = match key {
        None => json!([1, 1]),
        Some(key) => c.evaluate(
            &format!(
                "(() => {{ const e = document.querySelector('[data-rweb-id=\"{key}\"]'); \
                 e.scrollIntoView({{ block: 'nearest', behavior: 'instant' }}); \
                 const r = e.getBoundingClientRect(); \
                 return [r.x + r.width / 2, r.y + r.height / 2]; }})()"
            ),
            Instant::now() + WAIT,
        )?,
    };
    let (x, y) = (at[0].as_f64().unwrap_or(0.0), at[1].as_f64().unwrap_or(0.0));
    mouse(c, "mouseMoved", (x, y))?;
    Ok((x, y))
}

fn mouse(c: &mut Chrome, kind: &str, (x, y): (f64, f64)) -> Result<()> {
    let button = if kind == "mouseMoved" { "none" } else { "left" };
    c.call(
        "Input.dispatchMouseEvent",
        json!({ "type": kind, "x": x, "y": y, "button": button, "clickCount": 1 }),
        Instant::now() + WAIT,
    )
    .map(drop)
}

/// Waits until the CSS property `name` of the node `key` is `value`, as the browser works it
/// out.
fn shows(c: &mut Chrome, key: &str, name: &str, value: &str) -> Result<()> {
    let read =
        format!("getComputedStyle(document.querySelector('[data-rweb-id=\"{key}\"]')).{name}");
    wait_for(c, &format!("{read} === '{value}'")).map_err(|e| {
        let seen = c.evaluate(&read, Instant::now() + WAIT);
        Error::new(format!("{e}; it is {seen:?}"))
    })
}

/// Waits until the text of the node `key` is `text`.
pub(super) fn says(c: &mut Chrome, key: &str, text: &str) -> Result<()> {
    let read = text_of(key);
    wait_for(c, &format!("{read} === '{text}'")).map_err(|e| {
        let seen = c.evaluate(&read, Instant::now() + WAIT);
        Error::new(format!("{e}; it says {seen:?}"))
    })
}

const HOVERED: &str = "rgb(232, 240, 254)";

fn looks(c: &mut Chrome) -> Result<()> {
    let at = point(c, Some("pack"))?;
    shows(c, "pack", "backgroundColor", HOVERED)?;
    shows(c, "pack", "borderTopColor", "rgb(26, 115, 232)")?;
    mouse(c, "mousePressed", at)?;
    shows(c, "pack", "backgroundColor", "rgb(198, 218, 252)")?;
    // Let go elsewhere, so it is no click.
    let away = point(c, None)?;
    mouse(c, "mouseReleased", away)?;
    wait_for(
        c,
        &format!(
            "getComputedStyle(__rwebKey('pack')).backgroundColor !== '{HOVERED}' \
             && !__rwebKey('pack').matches(':hover, :active')"
        ),
    )?;
    // The focus from the keyboard.
    c.evaluate("__rwebKey('find').focus()", Instant::now() + WAIT)?;
    stroke(c, ("Tab", 9, ""), 0, 0)?;
    wait_for(c, "document.activeElement === __rwebKey('pack')")?;
    shows(c, "pack", "borderTopColor", "rgb(26, 115, 232)")?;
    says(c, "packed", "Packed 0 of 5.")?;
    no_request(c)
}

/// The disclosure and what it toggles are as `open` says.
fn is_open(c: &mut Chrome, open: bool) -> Result<()> {
    wait_for(
        c,
        &format!(
            "(() => {{ const [more, words] = [__rwebKey('more'), __rwebKey('returns')]; \
             return more.getAttribute('aria-expanded') === '{open}' \
             && more.getAttribute('aria-controls') === words.id \
             && (words.getClientRects().length > 0) === {open}; }})()"
        ),
    )
}

fn disclosure(c: &mut Chrome) -> Result<()> {
    is_open(c, false)?;
    click(c, "[data-rweb-id=\"more\"]")?;
    is_open(c, true)?;
    press(c, "Enter", 0)?;
    is_open(c, false)?;
    press(c, " ", 0)?;
    is_open(c, true)?;
    no_request(c)
}

fn quiet(c: &mut Chrome) -> Result<()> {
    let pass = |c: &mut Chrome, ms: u32| {
        c.evaluate(&format!("__rwebPass({ms})"), Instant::now() + WAIT)
            .map(drop)
    };
    click(c, "[data-rweb-id=\"find\"]")?;
    for letter in ["c", "u", "p"] {
        type_text(c, letter)?;
        pass(c, 299)?;
    }
    no_request(c)?;
    says(c, "looked", "Looked 0 times.")?;
    pass(c, 1)?;
    // The page answers what it heard in order: one more report would show as one more look.
    says(c, "looked", "Looked 1 times.")?;
    says(c, "found", "Blue cupRed cup")?;
    // `p` is a button's key, and was typed.
    says(c, "packed", "Packed 0 of 5.")
}

/// Presses the key (its name, its code and the text it types), with CDP's `modifiers`, held for
/// `repeats` repeats.
pub(super) fn stroke(
    c: &mut Chrome,
    (key, code, text): (&str, u32, &str),
    modifiers: u32,
    repeats: usize,
) -> Result<()> {
    let mut kinds = vec![("keyDown", false)];
    kinds.extend(vec![("keyDown", true); repeats]);
    kinds.push(("keyUp", false));
    for (kind, repeat) in kinds {
        let text = if kind == "keyUp" { "" } else { text };
        c.call(
            "Input.dispatchKeyEvent",
            json!({
                "type": kind, "key": key, "text": text, "modifiers": modifiers,
                "windowsVirtualKeyCode": code, "autoRepeat": repeat,
            }),
            Instant::now() + WAIT,
        )?;
    }
    Ok(())
}

/// Presses the key and fails unless the browser gets it as it was, with nothing done about it.
fn left_alone(c: &mut Chrome, key: (&str, u32, &str)) -> Result<()> {
    c.evaluate(
        "window.__rwebLeft = null, addEventListener('keydown', \
         (e) => { window.__rwebLeft = [e.key, e.defaultPrevented]; }, { once: true }), true",
        Instant::now() + WAIT,
    )?;
    stroke(c, key, 0, 0)?;
    let seen = c.evaluate("JSON.stringify(__rwebLeft)", Instant::now() + WAIT)?;
    let expected = json!([key.0, false]).to_string();
    if seen.as_str() == Some(&expected) {
        Ok(())
    } else {
        Err(Error::new(format!("{key:?} came to the page as {seen}")))
    }
}

fn keys(c: &mut Chrome) -> Result<()> {
    let p = ("p", 80, "p");
    c.evaluate("document.activeElement.blur()", Instant::now() + WAIT)?;
    stroke(c, p, 0, 2)?;
    says(c, "packed", "Packed 1 of 5.")?;
    stroke(c, p, 0, 0)?;
    // Had the held key counted again, this is more.
    says(c, "packed", "Packed 2 of 5.")?;
    left_alone(c, ("ArrowDown", 40, ""))?;
    left_alone(c, (" ", 32, " "))?;
    // Where the user types, with the platform's own modifier: control is 2 and command is 4.
    click(c, "[data-rweb-id=\"find\"]")?;
    let apple = c.evaluate(
        "/^(Mac|iP)/.test(navigator.platform)",
        Instant::now() + WAIT,
    )?;
    let secondary = if apple == json!(true) { 4 } else { 2 };
    stroke(c, ("Enter", 13, ""), secondary, 0)?;
    says(c, "packed", "Packed 5 of 5.")?;
    // Both buttons are disabled, look it, and have no key.
    shows(c, "pack", "opacity", "0.5")?;
    c.evaluate("document.activeElement.blur()", Instant::now() + WAIT)?;
    left_alone(c, p)
}

/// The page of a server without the shell's files, so without scripts.
pub fn plain(c: &mut Chrome, base: &str, guard: Duration) -> Outcome {
    outcome(
        "without scripts a node looks as it declares, and what a disclosure hides is in sight",
        (|| {
            load(c, &format!("{base}{PAGE}"), guard)?;
            expect(
                &c.evaluate(
                    "document.scripts.length === 0 && document.querySelector(\
                     '[data-rweb-id=\"returns\"]').getClientRects().length > 0",
                    Instant::now() + WAIT,
                )?,
                || "it has a script, or hides a text".into(),
            )?;
            point(c, Some("pack"))?;
            shows(c, "pack", "backgroundColor", HOVERED)
        })(),
    )
}
