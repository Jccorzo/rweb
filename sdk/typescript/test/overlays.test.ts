// Dialogs, popovers and menus (`docs/VIEW.md`, section 18): how a description says each, the rules
// on them, and their HTML.

import assert from "node:assert/strict";
import { test } from "node:test";

import type { Desc } from "../src/build.js";
import { box, button, checkbox, dialog, disclosure, link_box, list, menu, popover, select, text, text_input } from "../src/elements.js";
import { ViewError } from "../src/errors.js";
import { treeHtml } from "../src/html.js";
import { DEFAULT_LIMITS } from "../src/limits.js";
import { Producer } from "../src/producer.js";
import { formatOp } from "../src/text.js";

function refuses(desc: Desc, code: string, why: string, p = new Producer()): void {
  assert.throws(
    () => p.render(desc),
    (e: unknown) => {
      assert.ok(e instanceof ViewError, String(e));
      assert.equal(e.code, code, e.message);
      assert.ok(e.message.includes(why), e.message);
      return true;
    },
  );
}

const opens = (toggles: string, key?: string) => disclosure({ toggles, key }, text(toggles));

test("a dialog is one where it is in the page, and says nothing only a script makes true", () => {
  const p = new Producer();
  const ops = p
    .render(
      box(
        {},
        opens("ask"),
        dialog({ key: "ask", must_answer: true }, button({ closes: true }, text("Yes"))),
        opens("menu"),
        menu({ key: "menu", side: "top", side_align: "end" }, checkbox({}, text("Pin"))),
        opens("tip"),
        popover({ key: "tip", anchor: "menu" }),
      ),
    )
    .ops.map(formatOp);
  assert.ok(ops.includes("create 4 dialog fallback=box"), ops.join("\n"));
  assert.ok(ops.includes('set 4 key="ask" must_answer=true'), ops.join("\n"));
  assert.ok(ops.includes("set 5 closes=true"), ops.join("\n"));
  const html = treeHtml(p.tree);
  assert.ok(html.includes('<dialog data-rweb-node="4" class="rweb-dialog" data-rweb-id="ask" open>'), html);
  assert.ok(html.includes('class="rweb-menu"') && html.includes('class="rweb-popover"'), html);
  for (const claim of ["popover=", "aria-modal", 'role="menu', "aria-haspopup"]) assert.ok(!html.includes(claim), claim);
});

test("a tooltip is the title of what the user presses, and of nothing else", () => {
  const titles = (desc: Desc) => {
    const p = new Producer();
    p.render(desc);
    return treeHtml(p.tree).match(/ title="[^"]*"/g) ?? [];
  };
  const tooltip = "As it \"was\"";
  const said = ' title="As it &quot;was&quot;"';
  assert.deepEqual(titles(button({ tooltip, disabled: true })), [said]);
  assert.deepEqual(titles(link_box({ tooltip, href: "/" })), [said]);
  assert.deepEqual(titles(box({ tooltip, clickable: true })), [said]);
  // Where the pointer is, and where the focus is.
  assert.deepEqual(titles(checkbox({ tooltip }, text("Pin"))), [said, said]);
  assert.deepEqual(titles(box({ tooltip }, text_input("", { tooltip }), button({ tooltip: "" }))), []);
});

test("one that cannot be what it is declared as is refused, and so is a patch that leaves one", () => {
  const tip = (props: { anchor?: string }, ...inside: Desc[]) => [opens("tip"), popover({ key: "tip", ...props }, ...inside)];
  refuses(box({}, dialog({ key: "ask" })), "bad_overlay", "no disclosure toggles it");
  refuses(box({}, ...tip({ anchor: "gone" })), "bad_overlay", "no node has the key");
  refuses(box({}, ...tip({ anchor: "two" }), box({ key: "two" }), box({ key: "two" })), "bad_overlay", "several nodes");
  refuses(box({}, ...tip({ anchor: "in" }, box({ key: "in" }))), "bad_overlay", "or in it");
  refuses(box({}, ...tip({ anchor: "word" }), text("x", { key: "word" })), "bad_overlay", "no box");
  refuses(box({}, opens("ask"), dialog({ key: "ask" }, opens("tip")), popover({ key: "tip" })), "bad_overlay", "the same dialog");
  refuses(box({}, button({}, dialog({ key: "ask" })), opens("ask")), "misplaced", "");
  refuses(box({}, link_box({ href: "/x" }, dialog({ key: "ask" })), opens("ask")), "misplaced", "");
  const p = new Producer();
  const page = (...rest: Desc[]) => box({}, ...tip({ anchor: "code" }), ...rest);
  p.render(page(text_input("", { key: "code" })));
  refuses(page(), "bad_overlay", "no node has the key", p);
  p.render(page(text_input("", { key: "code" })));
});

test("a menu holds only items, and opens one menu more", () => {
  const page = (...items: Desc[]) => box({}, opens("menu"), menu({ key: "menu" }, box({}, ...items)), box({ key: "part" }), opens("sure"), dialog({ key: "sure" }));
  new Producer().render(page(button({ clickable: true }), checkbox({})));
  for (const item of [text_input("", {}), select({}), list({ total_rows: 0, row_height: 20 }), opens("part")]) {
    refuses(page(item), "bad_overlay", "no item of one");
  }
  const chain = (...names: string[]) => box({}, opens(names[0]!), ...names.map((name, i) => menu({ key: name }, ...names.slice(i + 1, i + 2).map((next) => opens(next)))));
  new Producer().render(chain("a", "b"));
  refuses(chain("a", "b", "c"), "bad_overlay", "two menus down");
});

test("no more are open than may be, in a patch too", () => {
  const most = DEFAULT_LIMITS.maxOpenOverlays;
  const page = (open: number) =>
    box({}, ...Array.from({ length: most + 1 }, (_, i) => [disclosure({ toggles: `p${i}`, checked: i < open }), popover({ key: `p${i}` })]).flat());
  const p = new Producer();
  p.render(page(most));
  refuses(page(most + 1), "too_many_open", "", p);
  refuses(page(most + 1), "too_many_open", "");
});
