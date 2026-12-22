// The producer: first renders as snapshots with ids in document order, patches that turn the
// last tree into the next, nodes kept by element and key, and refusals that name the node and
// change nothing.

import assert from "node:assert/strict";
import { test } from "node:test";

import { box, px, text } from "../src/elements.js";
import { ViewError } from "../src/errors.js";
import { DEFAULT_LIMITS } from "../src/limits.js";
import { encodeOps } from "../src/ops.js";
import { Producer, snapshot } from "../src/producer.js";
import { dump, formatOp } from "../src/text.js";
import { Tree } from "../src/tree.js";
import { color, length } from "../src/values.js";
import { toHex } from "../src/wire.js";
import { mutate, randomDesc, rng } from "./trees.js";

/** A dump without ids: the tree's shape and values. */
function shape(tree: Tree): string {
  return dump(tree).replace(/^( *)\d+ /gm, "$1");
}

const page = () =>
  box(
    { key: "page", flow: "column", gap: px(8) },
    text("Hello", { bold: true, text_size: px(20) }),
    box({ key: "row", flow: "row" }, text("a"), text("b")),
  );

test("a first render is a snapshot with ids in document order from 1", () => {
  const p = new Producer();
  const out = p.render(page());
  assert.equal(out.kind, "snapshot");
  assert.deepEqual(
    out.ops.map(formatOp),
    [
      'create 1 box',
      'set 1 key="page" flow=column gap=8px',
      'root 1',
      'create 2 text',
      'set 2 text_size=20px bold=true',
      'text 2 "Hello"',
      'insert 1 0 2',
      'create 3 box',
      'set 3 key="row" flow=row',
      'insert 1 1 3',
      'create 4 text',
      'text 4 "a"',
      'insert 3 0 4',
      'create 5 text',
      'text 5 "b"',
      'insert 3 1 5',
    ],
  );
  // It is the tree's one encoding.
  assert.equal(toHex(out.bytes), toHex(encodeOps(p.tree.snapshotOps())));
  assert.equal(toHex(snapshot(page())), toHex(out.bytes));
});

test("an unchanged tree gives an empty patch", () => {
  const p = new Producer();
  p.render(page());
  const out = p.render(page());
  assert.equal(out.kind, "patch");
  assert.equal(out.bytes.length, 0);
});

test("a patch changes what changed and keeps the rest", () => {
  const p = new Producer();
  p.render(page());
  const out = p.render(
    box(
      { key: "page", flow: "row", gap: px(8) },
      text("Hello!", { bold: true }),
      box({ key: "row", flow: "row" }, text("a"), text("b")),
    ),
  );
  assert.deepEqual(out.ops.map(formatOp), ["set 1 flow=row", "clear 2 text_size", 'text 2 "Hello!"']);
});

test("keyed children that move keep their ids", () => {
  const items = (keys: string[]) => box({}, ...keys.map((k) => text(k, { key: k })));
  const p = new Producer();
  p.render(items(["a", "b", "c", "d"]));
  const out = p.render(items(["d", "a", "b", "c"]));
  assert.deepEqual(out.ops.map(formatOp), ["insert 1 0 5"]);
  const out2 = p.render(items(["a", "c", "x"]));
  assert.deepEqual(out2.ops.map(formatOp), ["remove 5", "remove 3", "create 6 text", 'set 6 key="x"', 'text 6 "x"', "insert 1 2 6"]);
});

test("a new root of another element replaces the old one", () => {
  const p = new Producer();
  p.render(box({}, text("a")));
  const out = p.render(text("only"));
  assert.deepEqual(out.ops.map(formatOp), ["remove 1", "create 3 text", 'text 3 "only"', "root 3"]);
});

test("random patches turn each tree into the next", () => {
  for (let seed = 1; seed <= 300; seed++) {
    const r = rng(seed);
    const p = new Producer();
    const reader = new Tree();
    let desc = randomDesc(r);
    reader.applySnapshot(p.render(desc).ops);
    for (let i = 0; i < 6; i++) {
      desc = i % 3 === 2 ? randomDesc(r) : mutate(r, desc);
      const out = p.render(desc);
      assert.equal(out.kind, "patch");
      reader.applyPatch(out.ops);
      const fresh = new Producer();
      fresh.render(desc);
      assert.equal(shape(reader), shape(fresh.tree), `seed ${seed}, render ${i + 2}`);
      assert.equal(dump(reader), dump(p.tree), `seed ${seed}, render ${i + 2}`);
    }
  }
});

test("a resync gives the whole tree as a snapshot, ids kept", () => {
  const p = new Producer();
  p.render(page());
  p.resync();
  const out = p.render(page());
  assert.equal(out.kind, "snapshot");
  assert.equal(toHex(out.bytes), toHex(snapshot(page())));
  assert.equal(p.render(page()).bytes.length, 0);
});

/** Asserts that `f` throws a view error with `code`, about the node at `where`. */
function refuses(f: () => unknown, code: string, where?: string) {
  assert.throws(f, (e: unknown) => {
    assert.ok(e instanceof ViewError, String(e));
    assert.equal(e.code, code, e.message);
    if (where !== undefined) {
      assert.equal(e.where, where, e.message);
      assert.match(e.message, new RegExp(where.replace(/[()[\]/]/g, "\\$&")));
    }
    return true;
  });
}

test("a refused render names the node and changes nothing", () => {
  const p = new Producer();
  p.render(page());
  const before = dump(p.tree);
  // A value of the wrong type, at the second child's first child.
  refuses(() => p.render(box({ key: "page" }, text("x"), box({ key: "row" }, text("y", { bold: "yes" as unknown as boolean })))), "bad_value", "/1/0");
  refuses(() => p.render(box({}, text("x".repeat(DEFAULT_LIMITS.maxTextBytes + 1)))), "text_too_long", "/0");
  refuses(() => p.render(box({ label: "x".repeat(DEFAULT_LIMITS.maxValueBytes + 1) })), "value_too_long", "/");
  refuses(() => p.render({ element: "text", props: {}, content: [] }), "content_mismatch", "/");
  refuses(() => p.render(box({ ["size" as "gap"]: px(1) })), "unknown_name", "/");
  assert.equal(dump(p.tree), before);
  // And it still patches from the tree it had.
  assert.equal(p.render(page()).bytes.length, 0);
});

test("a tree past the depth or node limits is refused", () => {
  let deep = text("leaf");
  for (let i = 0; i < DEFAULT_LIMITS.maxDepth; i++) deep = box({}, deep);
  refuses(() => new Producer().render(deep), "too_deep");
  let ok = text("leaf");
  for (let i = 1; i < DEFAULT_LIMITS.maxDepth; i++) ok = box({}, ok);
  assert.doesNotThrow(() => new Producer().render(ok));
  const wide = box({}, ...Array.from({ length: DEFAULT_LIMITS.maxNodes }, () => text("")));
  refuses(() => new Producer().render(wide), "too_many_nodes");
});

test("values are checked where they are made", () => {
  assert.throws(() => length(-1, "px"), ViewError);
  assert.throws(() => length(Number.NaN, "px"), ViewError);
  assert.throws(() => length(1e39, "px"), ViewError);
  assert.equal(Object.is(length(-0, "px").value, 0), true);
  assert.deepEqual(color("#abc"), { r: 0xaa, g: 0xbb, b: 0xcc, a: 255 });
  assert.throws(() => color("#abcd"), ViewError);
  // A lone surrogate has no UTF-8: refused when the tree is produced.
  refuses(() => new Producer().render(box({}, text("\ud800"))), "invalid_utf8", "/0");
  refuses(() => new Producer().render(box({ label: "\udc00" })), "invalid_utf8", "/");
});
