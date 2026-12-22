// The generated tables: what is committed is what the vocabulary file gives, and the generator
// takes whatever the file holds (more elements, properties, enums, events) and refuses what it
// cannot type, naming the entry.

import assert from "node:assert/strict";
import * as fs from "node:fs";
import { test } from "node:test";

import { generate, readVocabulary, stale, VOCABULARY } from "../scripts/generate-vocabulary.js";
import { ELEMENTS, ENUMS, EVENTS, LEVEL, PROPERTIES } from "../src/vocab.js";

const text = fs.readFileSync(VOCABULARY, "utf8");

test("the committed tables are what the vocabulary file gives", () => {
  assert.deepEqual(stale(), [], "run `npm run generate`");
});

test("the tables hold every entry of the vocabulary file", () => {
  const v = JSON.parse(text) as {
    level: number;
    elements: { name: string; tag: number }[];
    properties: { name: string; tag: number; type: string }[];
    enums: { name: string; values: { name: string; value: number }[] }[];
    events: { name: string; tag: number }[];
  };
  assert.equal(LEVEL, v.level);
  assert.deepEqual(
    Object.entries(ELEMENTS).map(([n, e]) => [n, e.tag]),
    v.elements.map((e) => [e.name, e.tag]),
  );
  assert.deepEqual(
    Object.entries(PROPERTIES).map(([n, p]) => [n, p.tag, p.type === "enum" ? `enum:${(p as { enum: string }).enum}` : p.type]),
    v.properties.map((p) => [p.name, p.tag, p.type]),
  );
  for (const e of v.enums) {
    assert.deepEqual(
      Object.entries((ENUMS as Record<string, Record<string, { value: number }>>)[e.name]!).map(([n, x]) => [n, x.value]),
      e.values.map((x) => [x.name, x.value]),
    );
  }
  assert.deepEqual(
    Object.entries(EVENTS).map(([n, e]) => [n, e.tag]),
    v.events.map((e) => [e.name, e.tag]),
  );
});

/** The vocabulary file with `change` made to its parsed form. */
function changed(change: (v: Record<string, unknown[]>) => void): string {
  const v = JSON.parse(text) as Record<string, unknown[]>;
  change(v);
  return JSON.stringify(v);
}

test("entries appended to the file appear in the tables", () => {
  const files = generate(
    changed((v) => {
      v.elements!.push({ name: "field", tag: 3, level: 3, content: "text", doc: "A field." });
      v.properties!.push({ name: "placeholder", tag: 47, level: 3, type: "string", doc: "Shown when empty." });
      v.enums!.push({ name: "kind", level: 3, doc: "A kind.", values: [{ name: "plain", value: 0, level: 3, doc: "Plain." }] });
      v.properties!.push({ name: "kind", tag: 49, level: 3, type: "enum:kind", doc: "Its kind." });
      v.events!.push({ name: "input", tag: 3, level: 3, payload: "string", doc: "Typed." });
    }),
  );
  const vocab = files.get("src/vocab.ts")!;
  const elements = files.get("src/elements.ts")!;
  assert.match(vocab, /field: \{ tag: 3, level: 3, content: "text" \}/);
  assert.match(vocab, /placeholder: \{ tag: 47, level: 3, type: "string" \}/);
  assert.match(vocab, /kind: \{ tag: 49, level: 3, type: "enum", enum: "kind" \}/);
  assert.match(vocab, /input: \{ tag: 3, level: 3/);
  assert.match(vocab, /placeholder: string;/);
  assert.match(elements, /export function field\(text: string, props: Props = \{\}\): Desc/);
});

test("the generator refuses what it cannot type, naming the entry", () => {
  const refuses = (change: (v: Record<string, unknown[]>) => void, pattern: RegExp) =>
    assert.throws(() => readVocabulary(changed(change)), pattern);
  refuses((v) => v.properties!.push({ name: "size", tag: 51, level: 3, type: "number", doc: "" }), /size/);
  refuses((v) => v.properties!.push({ name: "mood", tag: 53, level: 3, type: "enum:mood", doc: "" }), /mood/);
  refuses((v) => v.elements!.push({ name: "pic", tag: 4, level: 3, content: "pixels", doc: "" }), /pic/);
  refuses((v) => v.elements!.push({ name: "box", tag: 5, level: 3, content: "children", doc: "" }), /box/);
  refuses((v) => v.properties!.push({ name: "Bad-Name", tag: 55, level: 3, type: "bool", doc: "" }), /Bad-Name/);
  refuses((v) => v.properties!.push({ name: "huge", tag: 2 ** 32, level: 3, type: "bool", doc: "" }), /huge/);
  refuses((v) => v.properties!.push({ name: "twin", tag: 1, level: 3, type: "bool", doc: "" }), /property tag `1`/);
});
