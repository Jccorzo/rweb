// The view format's conformance vectors, read from the files the Rust crate generates and
// tests against: every record's text written as its bytes and back, every step applied to a
// retained tree with the dump (or the refusal, with its code and offset) the vector gives, and
// every canonical snapshot written again from the tree it builds, byte for byte. So is what a
// producer writes for a page with long lists, to a reader that knows templates.

import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { test } from "node:test";

import { ViewError } from "../src/errors.js";
import { DEFAULT_LIMITS } from "../src/limits.js";
import { encodeOps } from "../src/ops.js";
import { Producer } from "../src/producer.js";
import { dump, formatOp, parseOp } from "../src/text.js";
import { Tree } from "../src/tree.js";
import { OPERATIONS } from "../src/vocab.js";
import { fromHex, toHex } from "../src/wire.js";
import { descOf } from "./trees.js";
import { VECTORS } from "./paths.js";

interface Step {
  name: string;
  kind: "snapshot" | "patch";
  canonical?: boolean;
  /** Whether the records are what a producer writes for the step's tree, to a reader that knows templates, after the steps before. */
  produced?: boolean;
  records?: [string, string][];
  bytes?: string;
  error?: { offset: number; code: string };
  dump: string[];
}

/** The files of batches: those with `steps`. The others (events, a guest's exchange) are not a producer's. */
function batchFiles(): string[] {
  return fs
    .readdirSync(VECTORS)
    .filter((f) => f.endsWith(".json"))
    .sort()
    .filter((f) => "steps" in JSON.parse(fs.readFileSync(path.join(VECTORS, f), "utf8")));
}

test("the vectors hold the batch files this test reads", () => {
  const files = batchFiles();
  assert.ok(files.length >= 4, `found ${files.join(", ")}`);
});

for (const file of batchFiles()) {
  test(`vectors: ${file}`, () => {
    const { steps } = JSON.parse(fs.readFileSync(path.join(VECTORS, file), "utf8")) as { steps: Step[] };
    const tree = new Tree();
    const producer = new Producer(DEFAULT_LIMITS, OPERATIONS.template.level);
    let [records, produced] = [0, 0];
    for (const step of steps) {
      const want = step.dump.map((l) => `${l}\n`).join("");
      if (step.records === undefined) {
        // Bytes no operation can express are a reader's test; the tree is unchanged by them.
        assert.ok(step.bytes !== undefined && step.error !== undefined, `${step.name}: bytes without a refusal`);
        assert.equal(dump(tree), want, step.name);
        continue;
      }
      const ops = step.records.map(([text, hex]) => {
        const op = parseOp(text);
        assert.equal(toHex(encodeOps([op])), hex, `${step.name}: ${text}`);
        assert.equal(formatOp(op), text, `${step.name}: the text of ${hex}`);
        records += 1;
        return op;
      });
      const apply = () => (step.kind === "snapshot" ? tree.applySnapshot(ops) : tree.applyPatch(ops));
      if (step.error !== undefined) {
        assert.throws(apply, (e: unknown) => {
          assert.ok(e instanceof ViewError, String(e));
          assert.equal(e.code, step.error!.code, `${step.name}: ${e.message}`);
          assert.equal(e.offset, step.error!.offset, `${step.name}: ${e.message}`);
          return true;
        });
      } else {
        apply();
      }
      assert.equal(dump(tree), want, step.name);
      if (step.produced === true) {
        if (step.kind === "snapshot") producer.resync();
        const sent = producer.render(descOf(tree));
        assert.equal(toHex(sent.bytes), step.records.map(([, hex]) => hex).join(""), `${step.name}: the producer's batch`);
        assert.equal(sent.kind, step.kind, step.name);
        produced += 1;
      }
      if (step.canonical === true) {
        const bytes = step.records.map(([, hex]) => hex).join("");
        assert.equal(toHex(encodeOps(tree.snapshotOps())), bytes, `${step.name}: the tree's snapshot`);
        // Where the ids are those a producer gives (document order from 1), a producer that
        // is given the same tree writes the same bytes.
        const ids = [...tree.walk()].map(([id]) => id);
        if (ids.every((id, i) => id === i + 1)) {
          assert.equal(toHex(new Producer().render(descOf(tree)).bytes), bytes, `${step.name}: the producer's snapshot`);
        }
      }
    }
    assert.ok(records > 0, "the file has records");
    assert.equal(produced, file === "18-rows.json" ? steps.length : 0, "the steps a producer made");
  });
}

test("hex reads back", () => {
  assert.deepEqual(fromHex("00ff10"), new Uint8Array([0, 255, 16]));
  assert.equal(fromHex("0"), undefined);
});
