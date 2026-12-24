// The TypeScript side of the cross-language tests (`crates/rweb-view/tests/typescript.rs`):
// reads pairs of descriptions as JSON on stdin and writes, as JSON on stdout, what this
// package makes of them: the first's snapshot, the patch from it to the second and back, and
// the first's dump and HTML; and the style sheet. And runs of pages: what this package sends of each
// to a reader that knows templates, and the dump of its tree after the batch the Rust producer made.
// The Rust test compares each with the Rust producer's and reader's.
//
// A description in JSON: `{"element": "box", "set": "set 1 key=\"a\" gap=8px", "content": [...]}`,
// with a string as the content of a text node. Its properties are the text of a `set`
// operation (`docs/VIEW.md`, section 10), read back with this package's reader of the text
// forms, so the two text forms are checked against each other too.

import { readFileSync } from "node:fs";

import type { Desc, Props } from "../src/build.js";
import { element } from "../src/build.js";
import { stylesheet, treeHtml } from "../src/html.js";
import { DEFAULT_LIMITS, type Limits } from "../src/limits.js";
import { Producer, type BatchKind } from "../src/producer.js";
import { dump, parseOp } from "../src/text.js";
import { propOfTag, Tree } from "../src/tree.js";
import { OPERATIONS, type ElementName } from "../src/vocab.js";
import { fromHex, toHex } from "../src/wire.js";
import { decodeOps } from "./client.js";
import { given } from "./trees.js";

interface JsonDesc {
  element: ElementName;
  set: string;
  content: JsonDesc[] | string;
}

function desc(j: JsonDesc): Desc {
  const props: Record<string, unknown> = {};
  if (j.set.length > 0) {
    const op = parseOp(j.set);
    if (op.op !== "set") throw new Error(`not a set: ${j.set}`);
    for (const p of op.props) {
      if (!("value" in p)) throw new Error(`a value this package cannot represent: ${j.set}`);
      props[propOfTag(p.tag)!] = given(p.value);
    }
  }
  return element(j.element, props as Props, typeof j.content === "string" ? j.content : j.content.map(desc));
}

/** What was made of a page: a batch, and the tree after it. */
interface Sent {
  readonly kind: BatchKind;
  readonly bytes: string;
  readonly dump: string;
}

/** Pages of one reader, one after another, each with whether it asks for the whole view first, and what the Rust producer sent for it. */
interface Run {
  readonly limits: Partial<Limits>;
  readonly steps: readonly { readonly page: { readonly desc: JsonDesc; readonly whole: boolean }; readonly sent: Sent }[];
}

/** What this package's producer sends for each page of `run`; the dump is of a tree that reads the Rust producer's batches. */
function send(run: Run): Sent[] {
  const limits = { ...DEFAULT_LIMITS, ...run.limits };
  const [producer, reader] = [new Producer(limits, OPERATIONS.template.level), new Tree()];
  return run.steps.map(({ page, sent }) => {
    const ops = decodeOps(fromHex(sent.bytes)!);
    if (sent.kind === "snapshot") reader.applySnapshot(ops, limits);
    else reader.applyPatch(ops, limits);
    if (page.whole) producer.resync();
    const { kind, bytes } = producer.render(desc(page.desc));
    return { kind, bytes: toHex(bytes), dump: dump(reader) };
  });
}

const input = JSON.parse(readFileSync(0, "utf8")) as { cases: { a: JsonDesc; b: JsonDesc }[]; runs: Run[] };
const results = input.cases.map(({ a, b }) => {
  try {
    const p = new Producer();
    const first = p.render(desc(a));
    const html = treeHtml(p.tree);
    const treeDump = dump(p.tree);
    const forward = p.render(desc(b));
    const back = p.render(desc(a));
    return { snapshot: toHex(first.bytes), forward: toHex(forward.bytes), back: toHex(back.bytes), dump: treeDump, html };
  } catch (err) {
    return { error: err instanceof Error ? err.message : String(err) };
  }
});
process.stdout.write(JSON.stringify({ results, runs: input.runs.map(send), stylesheet: stylesheet() }));
