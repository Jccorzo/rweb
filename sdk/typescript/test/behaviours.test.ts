// What a page declares and the browser carries out by itself (`docs/VIEW.md`, section 16): how a
// description says each, the rules on it, its HTML, and what a live page hears of it.

import assert from "node:assert/strict";
import { test } from "node:test";

import type { Desc } from "../src/build.js";
import { ManualClock } from "../src/clock.js";
import { box, button, disclosure, form, paragraph, strong, text, text_input } from "../src/elements.js";
import { ViewError } from "../src/errors.js";
import { treeHtml } from "../src/html.js";
import { DEFAULT_LIMITS } from "../src/limits.js";
import { livePage, type LivePage } from "../src/live.js";
import { Producer } from "../src/producer.js";
import { Site } from "../src/site.js";
import { formatOp } from "../src/text.js";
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
