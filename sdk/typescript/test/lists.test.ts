// Scroll containers and long lists: how a description of each is written, which rows stay the same
// nodes when a list takes in others, their HTML, the rules on what a list holds, and the event that
// asks for rows, down to a page's handler.

import assert from "node:assert/strict";
import { test } from "node:test";

import type { Desc, Props } from "../src/build.js";
import { box, list, list_rest, px, row, scroll, text } from "../src/elements.js";
import { ViewError } from "../src/errors.js";
import type { ViewEvent } from "../src/events.js";
import { treeHtml } from "../src/html.js";
import { DEFAULT_LIMITS, type Limits } from "../src/limits.js";
import { livePage, PageRun, type PageRequest } from "../src/live.js";
import { Producer } from "../src/producer.js";
import { formatOp } from "../src/text.js";

const NOBODY: PageRequest = { header: () => undefined, cookie: () => undefined };

/** A list of `total` rows that holds `rows`, and says so when they are not all. */
function long(total: number, rows: readonly number[], props: Props = {}): Desc {
  const rest = rows.length < total ? [list_rest({}, text(`${total} in all`))] : [];
  return list({ total_rows: total, row_height: 20, ...props }, ...rows.map((row_index) => row({ row_index }, text(`row ${row_index}`))), ...rest);
}

function refuses(desc: Desc, code: string, where: string, limits: Limits = DEFAULT_LIMITS): void {
  assert.throws(
    () => new Producer(limits).render(desc),
    (e: unknown) => {
      assert.ok(e instanceof ViewError, String(e));
      assert.equal(e.code, code, e.message);
      assert.equal(e.where, where, e.message);
      return true;
    },
  );
}

test("the rows a list goes on holding are the same nodes, and are not sent again", () => {
  const p = new Producer();
  p.render(long(100, [3, 4, 5]));
  assert.deepEqual(p.render(long(100, [4, 5, 6])).ops.map(formatOp), [
    "remove 2",
    "create 10 row fallback=box",
    "set 10 row_index=6",
    "insert 1 2 10",
    "create 11 text",
    'text 11 "row 6"',
    "insert 10 0 11",
  ]);
  // An author's id goes before the index: the row is the same though it is another in the list.
  const q = new Producer();
  const keyed = (row_index: number) => list({ total_rows: 9, row_height: 20 }, row({ row_index, key: "a" }), list_rest());
  q.render(keyed(3));
  assert.deepEqual(q.render(keyed(4)).ops.map(formatOp), ["set 2 row_index=4"]);
});

test("their HTML scrolls by itself, and a list says which of its rows it holds", () => {
  const p = new Producer();
  p.render(
    box(
      {},
      scroll({ max_height: px(200), gap: px(4) }, text("notes")),
      scroll({ scroll_axis: "horizontal", flow: "column", justify: "center", gap: px(4) }, text("photos")),
      long(3, [1], { padding_top: px(9), gap: px(4), flow: "row", label: "Orders" }),
    ),
  );
  assert.equal(
    treeHtml(p.tree),
    '<div data-rweb-node="1" class="rweb-box">' +
      '<div data-rweb-node="2" class="rweb-scroll" style="overflow:hidden auto;max-height:200px;gap:4px;">notes</div>' +
      '<div data-rweb-node="4" class="rweb-scroll" style="overflow:auto hidden;display:grid;grid-auto-flow:column;grid-auto-columns:max-content;gap:4px;">photos</div>' +
      '<div data-rweb-node="6" class="rweb-list" style="display:flex;flex-direction:column;" role="list" aria-label="Orders">' +
      '<div data-rweb-node="7" class="rweb-row" role="listitem" aria-setsize="3" aria-posinset="2">row 1</div>' +
      '<div data-rweb-node="9" class="rweb-rest" role="listitem">3 in all</div>' +
      "</div></div>",
  );
});

test("a list a reader would refuse is refused, naming the node", () => {
  refuses(box({}, row({ row_index: 0 })), "misplaced", "/0");
  refuses(box({}, list_rest()), "misplaced", "/0");
  refuses(list({ total_rows: 0, row_height: 20 }, box({})), "misplaced", "/0");
  refuses(list({ total_rows: 2, row_height: 20 }, list_rest(), row({ row_index: 0 })), "misplaced", "/1");
  refuses(list({ total_rows: 2, row_height: 20 }, list_rest(), list_rest()), "misplaced", "/1");
  refuses(list({ row_height: 20 }), "missing_property", "/");
  refuses(list({ total_rows: 0 }), "missing_property", "/");
  refuses(list({ total_rows: 1, row_height: 20 }, row()), "missing_property", "/0");
  refuses(long(5, [1, 1]), "row_order", "/1");
  refuses(long(5, [2, 1]), "row_order", "/1");
  refuses(long(5, [5]), "row_outside", "/0");
  refuses(list({ total_rows: 2, row_height: 20 }, row({ row_index: 1 })), "missing_rest", "/");
  refuses(list({ total_rows: DEFAULT_LIMITS.maxTotalRows + 1, row_height: 1 }, list_rest()), "out_of_range", "/");
  for (const row_height of [0, DEFAULT_LIMITS.maxRowHeight + 1]) refuses(long(1, [0], { row_height }), "out_of_range", "/");
  refuses(long(1025, [], { row_height: 8192 }), "list_too_high", "/");
  new Producer().render(long(1024, [], { row_height: 8192 }));
  refuses(long(9, [1, 2, 3]), "too_many_rows", "/", { ...DEFAULT_LIMITS, maxListRows: 2 });
  const inside = (inner: Desc) => list({ total_rows: 1, row_height: 20 }, row({ row_index: 0 }, box({}, inner)));
  new Producer().render(inside(long(1, [0])));
  refuses(inside(inside(long(1, [0]))), "list_too_deep", "/0/0/0/0/0/0");
});

test("a patch is held to the same rules, and a refused one changes nothing", () => {
  const p = new Producer();
  // Much around the list: a patch is a small part of the tree, and only what it changed is looked at.
  const much = Array.from({ length: 900 }, () => text("x"));
  const page = (l: Desc) => box({}, l, box({}, ...much));
  const all = (total_rows: number, rows: readonly number[]) => page(list({ total_rows, row_height: 20 }, ...rows.map((row_index) => row({ row_index }))));
  p.render(all(3, [0, 1, 2]));
  const before = treeHtml(p.tree);
  const refused = (desc: Desc, code: string) => assert.throws(() => p.render(desc), (e: unknown) => e instanceof ViewError && e.code === code, code);
  // One row fewer, a total that changes, an index that does.
  refused(all(3, [0, 1]), "missing_rest");
  refused(all(4, [0, 1, 2]), "missing_rest");
  refused(all(2, [0, 1, 2]), "row_outside");
  refused(page(list({ total_rows: 3, row_height: 20 }, ...[0, 2, 1].map((row_index, i) => row({ row_index, key: `r${i}` })))), "row_order");
  refused(page(list({ total_rows: 3 }, ...[0, 1, 2].map((row_index) => row({ row_index })))), "missing_property");
  assert.equal(treeHtml(p.tree), before);
  p.render(all(2, [0, 1]));
});

test("a page hears which rows a list needs, while the list has them", () => {
  interface State {
    readonly rows: readonly number[];
    readonly total: number;
    readonly heard: readonly unknown[];
  }
  const page = livePage<State>({
    route: "/orders",
    start: () => ({ rows: [0, 1], total: 100, heard: [] }),
    render: ({ rows, total }) =>
      // Said of what is no list, `total_rows` means nothing.
      box({ clickable: true, key: "fewer", total_rows: 100 }, box({ clickable: true, key: "more" }), long(total, rows, { key: "orders" })),
    on: {
      viewport: {
        orders: (state, { type, key, first, last }) => ({
          ...state,
          rows: Array.from({ length: last - first + 1 }, (_, i) => first + i),
          heard: [...state.heard, [type, key, first, last]],
        }),
        fewer: (state, { key }) => ({ ...state, heard: [...state.heard, [key, "is no list"]] }),
      },
      click: { fewer: (state) => ({ ...state, total: 10, rows: [] }), more: (state) => ({ ...state, total: 5000 }) },
    },
  });
  const start = page.start({ path: "/orders", params: {}, query: new URLSearchParams(), request: NOBODY } as never) as State;
  let heard: readonly unknown[] = [];
  const run = new PageRun<State>({ ...page, render: (s) => ((heard = s.heard), page.render(s)) }, { path: "/orders" } as never, start);
  run.first();
  const list = 3;
  const send = (event: ViewEvent) => {
    run.input([{ input: "event", event, bytes: 5 }], NOBODY);
    return run.take();
  };
  assert.ok(send({ event: "viewport", node: list, first: 40, last: 42 }) !== undefined);
  assert.deepEqual(heard, [["viewport", "orders", 40, 42]]);
  assert.ok(send({ event: "viewport", node: list, first: 98, last: 99 }) !== undefined);
  // About a node that is no list, from a later row to an earlier, or rows the list does not have.
  const late: readonly (readonly [number, number, number])[] = [
    [1, 0, 1],
    [9999, 0, 1],
    [list, 7, 6],
    [list, 99, 100],
    [list, 100, 101],
  ];
  const ignored = (cases: typeof late) => {
    const before = heard.length;
    for (const [node, first, last] of cases) assert.equal(send({ event: "viewport", node, first, last }), undefined, `${node}: ${first} to ${last}`);
    assert.equal(heard.length, before);
  };
  ignored(late);
  // As many as a list holds at once, and one more.
  assert.ok(send({ event: "click", node: 2 }) !== undefined);
  assert.ok(send({ event: "viewport", node: list, first: 5, last: 1004 }) !== undefined);
  assert.deepEqual(heard.at(-1), ["viewport", "orders", 5, 1004]);
  ignored([[list, 5, 1005]]);
  // It became shorter since the browser drew it: the browser asks again, for what it has.
  assert.ok(send({ event: "click", node: 1 }) !== undefined);
  ignored([[list, 8, 30]]);
  assert.ok(send({ event: "viewport", node: list, first: 8, last: 9 }) !== undefined);
  assert.deepEqual(heard.at(-1), ["viewport", "orders", 8, 9]);
  assert.equal(run.end, undefined);
});
