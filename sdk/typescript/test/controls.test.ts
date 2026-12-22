// Forms and controls: how a description of each is written, its HTML, the rules on where each
// may be, and that a write to a control's value is a plain write with no edit count (this
// producer takes no events, so it has seen no edit).

import assert from "node:assert/strict";
import { test } from "node:test";

import type { Desc } from "../src/build.js";
import { box, button, checkbox, form, option, px, radio_group, select, switch_, text, text_area, text_input } from "../src/elements.js";
import { ViewError } from "../src/errors.js";
import { treeHtml } from "../src/html.js";
import { DEFAULT_LIMITS } from "../src/limits.js";
import { Producer } from "../src/producer.js";
import { formatOp } from "../src/text.js";

function html(desc: Desc): string {
  const p = new Producer();
  p.render(desc);
  return treeHtml(p.tree);
}

function refuses(desc: Desc, code: string, where: string): void {
  assert.throws(
    () => new Producer().render(desc),
    (e: unknown) => {
      assert.ok(e instanceof ViewError, String(e));
      assert.equal(e.code, code, e.message);
      assert.equal(e.where, where, e.message);
      return true;
    },
  );
}

test("a control is created with its fallback, and a new value is a plain write", () => {
  const page = (value: string, on: boolean) => form({}, text_input(value, { name: "to" }), checkbox({ name: "gift", checked: on }, text("Gift")));
  const p = new Producer();
  assert.deepEqual(p.render(page("Ada", false)).ops.map(formatOp), [
    "create 1 form fallback=box",
    "root 1",
    "create 2 text_input fallback=text",
    'set 2 name="to"',
    'text 2 "Ada"',
    "insert 1 0 2",
    "create 3 checkbox fallback=box",
    'set 3 name="gift" checked=false',
    "insert 1 1 3",
    "create 4 text",
    'text 4 "Gift"',
    "insert 3 0 4",
  ]);
  assert.deepEqual(p.render(page("Grace", true)).ops.map(formatOp), ['text 2 "Grace"', "set 3 checked=true"]);
});

test("a description's edit count is never written", () => {
  const p = new Producer();
  assert.deepEqual(p.render(text_input("a", { edits: 3 })).ops.map(formatOp), ["create 1 text_input fallback=text", 'text 1 "a"', "root 1"]);
  assert.deepEqual(p.render(text_input("a", { edits: 4 })).ops, []);
});

test("a count is a whole number of 32 bits", () => {
  assert.deepEqual(new Producer().render(text_input("", { max_length: 300 })).ops.map(formatOp)[1], "set 1 max_length=300");
  for (const bad of [-1, 1.5, 2 ** 32, Number.NaN, "3"]) refuses(text_input("", { max_length: bad as number }), "bad_value", "/");
});

test("each control's HTML", () => {
  assert.equal(
    html(
      form(
        { key: "f", gap: px(8) },
        text_input('a"b', { name: "to", label: "To", placeholder: "Who", max_length: 80, required: true, read_only: true, disabled: true }),
        text_area("\nline", { name: "note" }),
        button({ submits: true, pending: true }, text("Save")),
        button({}, text("Other")),
      ),
    ),
    '<form data-rweb-node="1" class="rweb-form" style="gap:8px;" data-rweb-id="f" role="form" method="dialog">' +
      '<input data-rweb-node="2" class="rweb-input" aria-label="To" type="text" name="to" value="a&quot;b" placeholder="Who" maxlength="80" required readonly disabled>' +
      '<textarea data-rweb-node="3" class="rweb-textarea" name="note">\n\nline</textarea>' +
      '<button data-rweb-node="4" class="rweb-button" type="submit" disabled aria-busy="true">Save</button>' +
      '<button data-rweb-node="6" class="rweb-button" type="button">Other</button>' +
      "</form>",
  );
  assert.equal(
    html(box({}, checkbox({ name: "a", checked: true }, text("A")), switch_({ required: true }, text("B")))),
    '<div data-rweb-node="1" class="rweb-box">' +
      '<label data-rweb-node="2" class="rweb-check"><input type="checkbox" name="a" checked>A</label>' +
      '<label data-rweb-node="4" class="rweb-switch"><input type="checkbox" role="switch" required>B</label>' +
      "</div>",
  );
  const options = () => [option("One", { value: "1" }), option("Two", { value: "2", disabled: true })];
  assert.equal(
    html(box({}, select({ name: "n", value: "2" }, ...options()), radio_group({ name: "r", value: "1", disabled: true }, ...options()))),
    '<div data-rweb-node="1" class="rweb-box">' +
      '<select data-rweb-node="2" class="rweb-select" name="n">' +
      '<option data-rweb-node="3" class="rweb-option" value="1">One</option>' +
      '<option data-rweb-node="4" class="rweb-option" value="2" disabled selected>Two</option></select>' +
      '<div data-rweb-node="5" class="rweb-radios" role="radiogroup">' +
      '<label data-rweb-node="6" class="rweb-option"><input type="radio" name="rweb-5" value="1" disabled checked>One</label>' +
      '<label data-rweb-node="7" class="rweb-option"><input type="radio" name="rweb-5" value="2" disabled>Two</label></div>' +
      "</div>",
  );
});

test("a form a reader would refuse is refused, naming the node", () => {
  refuses(box({}, option("x", { value: "x" })), "misplaced", "/0");
  refuses(select({}, text("x")), "misplaced", "/0");
  refuses(form({}, box({}, form({}))), "misplaced", "/0/0");
  refuses(button({}, box({}, checkbox({}))), "misplaced", "/0/0");
  refuses(form({}, text_input("", { name: "a" }), box({}, select({ name: "a" }))), "duplicate_name", "/1/0");
  refuses(select({}, ...Array.from({ length: DEFAULT_LIMITS.maxOptions + 1 }, (_, i) => option("", { value: String(i) }))), "too_many_options", "/");
  refuses(form({}, ...Array.from({ length: DEFAULT_LIMITS.maxFormControls + 1 }, (_, i) => checkbox({ name: String(i) }))), "too_many_controls", "/");
  refuses(box({}, text_input("x".repeat(DEFAULT_LIMITS.maxInputBytes + 1))), "input_too_long", "/0");
  // Two forms may use one name, and a patch is held to the same rules.
  const two = (second: string) => box({}, form({}, text_input("", { name: "a" }), text_input("", { name: second })), form({}, text_input("", { name: "a" })));
  const p = new Producer();
  p.render(two("b"));
  assert.throws(() => p.render(two("a")), /duplicate_name/);
  assert.deepEqual(p.render(two("b")).ops, []);
});
