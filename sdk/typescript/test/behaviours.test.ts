// What a page declares and the browser carries out by itself (`docs/VIEW.md`, section 17): how a
// description says each, the rules on it, its HTML, and what a live page hears of it.

import assert from "node:assert/strict";
import { test } from "node:test";

import type { Desc } from "../src/build.js";
import { ManualClock } from "../src/clock.js";
import { box, button, checkbox, disclosure, form, list, list_rest, paragraph, row, scroll, strong, text, text_input } from "../src/elements.js";
import { ViewError } from "../src/errors.js";
import { treeHtml } from "../src/html.js";
import { DEFAULT_LIMITS } from "../src/limits.js";
import { livePage, type LivePage } from "../src/live.js";
import { Producer } from "../src/producer.js";
import { shortcutProblem } from "../src/shortcut.js";
import { Site } from "../src/site.js";
import { formatOp } from "../src/text.js";
import { RESERVED_KEYS } from "../src/vocab.js";
import { Client, direct, event, events } from "./client.js";

function refuses(desc: Desc, code: string, p = new Producer()): void {
  assert.throws(
    () => p.render(desc),
    (e: unknown) => {
      assert.ok(e instanceof ViewError, String(e));
      assert.equal(e.code, code, e.message);
      return true;
    },
  );
}

function open(page: LivePage<any>): Promise<Client> {
  return new Client(direct(new Site([page], { zstd: "raw", clock: new ManualClock(), log: assert.fail }))).load("/");
}

test("a disclosure is a button with a fallback, and says what it toggles", () => {
  const p = new Producer();
  p.render(box({}, disclosure({ toggles: "more", checked: true }, text("More")), paragraph({ key: "more" }, text("By road"))));
  assert.equal(
    treeHtml(p.tree),
    '<div data-rweb-node="1" class="rweb-box">' +
      '<button data-rweb-node="2" class="rweb-disclosure" type="button">More</button>' +
      '<p data-rweb-node="4" class="rweb-text" style="margin:0;" data-rweb-id="more">By road</p></div>',
  );
  const out = new Producer().render(box({ key: "a" }, box({}, disclosure({ toggles: "b" })), box({ key: "b" })));
  assert.ok(out.ops.map(formatOp).includes("create 3 disclosure fallback=box"));
});

test("a disclosure that toggles no node it can is refused, and so is a patch that leaves one", () => {
  const page = (...rest: Desc[]) => box({}, disclosure({ toggles: "more" }, text("More")), ...rest);
  refuses(box({}, disclosure({ toggles: undefined })), "missing_property");
  refuses(page(), "bad_toggle");
  refuses(page(box({ key: "more" }), text("", { key: "more" })), "bad_toggle");
  refuses(page(text("x", { key: "more" })), "bad_toggle");
  refuses(page(paragraph({}, strong("x", { key: "more" }))), "bad_toggle");
  refuses(page(disclosure({ toggles: "more" }), box({ key: "more" })), "bad_toggle");
  refuses(box({ key: "more" }, disclosure({ toggles: "more" })), "bad_toggle");
  refuses(disclosure({ toggles: "more", key: "more" }), "bad_toggle");
  refuses(box({}, button({}, disclosure({ toggles: "more" })), box({ key: "more" })), "misplaced");
  const many = Array.from({ length: DEFAULT_LIMITS.maxDisclosures + 1 }, (_, i) => box({}, disclosure({ toggles: `k${i}` }), box({ key: `k${i}` })));
  refuses(box({}, ...many), "too_many_disclosures");
  const p = new Producer();
  p.render(page(box({ key: "more" })));
  // The node goes, or loses its name.
  refuses(page(), "bad_toggle", p);
  refuses(page(box({})), "bad_toggle", p);
  assert.deepEqual(p.render(page(box({ key: "more" }))).ops, []);
});

test("a disclosure of a list or in a row comes and goes with it", () => {
  const more = (i: number) => [disclosure({ toggles: `more-${i}` }, text("More")), box({ key: `more-${i}` })];
  const page = (toggles: string, first: number) =>
    box(
      {},
      disclosure({ toggles }, text("Rows")),
      scroll({ key: "area" }, list({ key: "rows", total_rows: 9, row_height: 20 }, row({ key: `row-${first}`, row_index: first }, ...more(first)), list_rest({ key: "rest" }))),
    );
  for (const [toggles, stays] of [["area", true], ["rows", true], ["rest", true], ["row-1", false]] as const) {
    const p = new Producer();
    p.render(page(toggles, 1));
    // Another row in the place of the first, with a disclosure of its own.
    if (stays) p.render(page(toggles, 2));
    else refuses(page(toggles, 2), "bad_toggle", p);
  }
});

test("a key somebody else does something with, or that is none, is refused", () => {
  const bound = (shortcut: string) => button({ shortcut }, text("Go"));
  for (const chord of RESERVED_KEYS.keys()) refuses(bound(chord), "bad_shortcut");
  for (const bad of ["", "K", "kk", "f1", "alt-k", "shift-secondary-k", "shift-1", "secondary-", "k\n"]) refuses(bound(bad), "bad_shortcut");
  for (const chord of ["k", "shift-k", "secondary-k", "secondary-shift-k", "secondary-enter", "?", "/", "1", "secondary-/"]) {
    assert.equal(shortcutProblem(chord), undefined, chord);
    new Producer().render(bound(chord));
  }
  const many = (n: number) => box({}, ...Array.from({ length: n }, () => bound("k")));
  refuses(many(DEFAULT_LIMITS.maxShortcuts + 1), "too_many_shortcuts");
  const p = new Producer();
  p.render(many(DEFAULT_LIMITS.maxShortcuts));
  // As many still, one of them another.
  p.render(box({}, bound("j"), ...Array.from({ length: DEFAULT_LIMITS.maxShortcuts - 1 }, () => bound("k"))));
});

test("a key is said where the page is read aloud, on what it activates", () => {
  const said = (desc: Desc) => {
    const p = new Producer();
    p.render(desc);
    return /aria-keyshortcuts="([^"]*)"/.exec(treeHtml(p.tree))?.[1];
  };
  assert.equal(said(button({ shortcut: "secondary-enter" })), "Control+Enter Meta+Enter");
  assert.equal(said(box({ clickable: true, shortcut: "shift-k" })), "Shift+K");
  assert.equal(said(checkbox({ shortcut: "?" })), "?");
  assert.equal(said(box({ shortcut: "k" })), undefined);
  assert.equal(said(text_input("", { shortcut: "k" })), undefined);
});

test("a live page hears of a disclosure when it handles its change, and never in a submit", async () => {
  const c = await open(
    livePage({
      route: "/",
      start: () => ({ opened: false, said: "" }),
      render: (s: { opened: boolean; said: string }) =>
        form(
          { key: "form" },
          disclosure({ key: "toggle", name: "toggle", toggles: "panel", checked: s.opened, report: "edit" }),
          box({ key: "panel" }, text_input("", { key: "note", name: "note" })),
          button({ key: "send", submits: true }),
          text(s.said, { key: "said" }),
        ),
      on: {
        change: { toggle: (s, e) => ({ ...s, opened: e.state === true, said: String(e.state) }) },
        submit: { form: (s, e) => ({ ...s, said: [...e.fields.keys()].join() }) },
      },
    }),
  );
  const toggle = c.id("toggle");
  assert.equal(await c.post(events(event.change(toggle, 1, true))), "quiet");
  assert.equal(c.text("said"), "true");
  // One it was told of already, and a state that is not a disclosure's.
  await c.post(events(event.change(toggle, 2, { chosen: "true" })));
  assert.equal(c.text("said"), "true");
  await c.post(events(event.submit(c.id("form"), [{ node: c.id("note"), name: "note", edits: 1, state: { text: "x" } }, { node: toggle, name: "toggle", edits: 1, state: true }])));
  assert.equal(c.text("said"), "note");
});

test("a live page takes the change of a disclosure it asked to hear of, and of no other", async () => {
  const heard: string[] = [];
  const hear = (key: string) => (n: number) => {
    heard.push(key);
    return n;
  };
  const c = await open(
    livePage({
      route: "/",
      start: () => 0,
      render: () =>
        box(
          {},
          disclosure({ key: "asks", toggles: "a", report: "edit" }),
          disclosure({ key: "done", toggles: "b", report: "done" }),
          disclosure({ key: "silent", toggles: "c" }),
          disclosure({ key: "off", toggles: "d", report: "edit", disabled: true }),
          ...["a", "b", "c", "d"].map((key) => box({ key })),
        ),
      on: {
        change: { asks: hear("asks"), done: hear("done"), silent: hear("silent"), off: hear("off") },
        click: { asks: hear("a click") },
      },
    }),
  );
  await c.post(events(...["silent", "off", "asks", "done"].map((k) => event.change(c.id(k), 1, true)), event.click(c.id("asks"))));
  assert.deepEqual(heard, ["asks", "done"]);
});
