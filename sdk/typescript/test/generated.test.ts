// The generated tables: what is committed is what the vocabulary file gives, and the generator
// takes whatever the file holds (more elements, properties, enums, events) and refuses what it
// cannot type, naming the entry.

import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { test } from "node:test";

import ts from "typescript";

import { generate, readVocabulary, stale, VOCABULARY } from "../scripts/generate-vocabulary.js";
import { ELEMENTS, ENUMS, EVENTS, LEVEL, PROPERTIES, URL_CHARACTERS, URL_SCHEMES } from "../src/vocab.js";
import { PACKAGE_ROOT } from "./paths.js";

const text = fs.readFileSync(VOCABULARY, "utf8");

test("the committed tables are what the vocabulary file gives", () => {
  assert.deepEqual(stale(), [], "run `npm run generate`");
});

test("the tables hold every entry of the vocabulary file", () => {
  const v = JSON.parse(text) as {
    level: number;
    elements: { name: string; tag: number; fallback?: string }[];
    properties: { name: string; tag: number; type: string }[];
    enums: { name: string; values: { name: string; value: number }[] }[];
    events: { name: string; tag: number }[];
    urls: { schemes: string[]; characters: string };
  };
  assert.equal(LEVEL, v.level);
  assert.deepEqual({ schemes: URL_SCHEMES, characters: URL_CHARACTERS }, v.urls);
  assert.deepEqual(
    Object.entries(ELEMENTS).map(([n, e]) => [n, e.tag, "fallback" in e ? e.fallback : undefined]),
    v.elements.map((e) => [e.name, e.tag, e.fallback]),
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
      v.elements!.push({ name: "field", tag: 1003, level: 9, content: "text", fallback: "text", doc: "A field." });
      v.properties!.push({ name: "hint", tag: 1047, level: 9, type: "string", doc: "Shown when empty." });
      v.properties!.push({ name: "rows", tag: 1051, level: 9, type: "count", doc: "How many." });
      v.enums!.push({ name: "kind", level: 9, doc: "A kind.", values: [{ name: "plain", value: 0, level: 9, doc: "Plain." }] });
      v.properties!.push({ name: "kind", tag: 1049, level: 9, type: "enum:kind", doc: "Its kind." });
      v.events!.push({ name: "drop", tag: 1003, level: 9, payload: "string", doc: "Typed." });
    }),
  );
  const vocab = files.get("src/vocab.ts")!;
  const elements = files.get("src/elements.ts")!;
  assert.match(vocab, /field: \{ tag: 1003, level: 9, content: "text", fallback: "text" \}/);
  assert.match(vocab, /hint: \{ tag: 1047, level: 9, type: "string" \}/);
  assert.match(vocab, /kind: \{ tag: 1049, level: 9, type: "enum", enum: "kind" \}/);
  assert.match(vocab, /drop: \{ tag: 1003, level: 9/);
  assert.match(vocab, /hint: string;/);
  assert.match(vocab, /rows: number;/);
  assert.match(elements, /export function field\(text: string, props: Props = \{\}\): Desc/);
});

/** What the compiler says of `file` with the generated tables made from `vocabulary`. */
function compiled(file: string, vocabulary: string): string[] {
  const made = new Map([...generate(vocabulary)].map(([f, content]) => [path.join(PACKAGE_ROOT, f), content]));
  const config = ts.getParsedCommandLineOfConfigFile(path.join(PACKAGE_ROOT, "tsconfig.json"), { noEmit: true }, { ...ts.sys, onUnRecoverableConfigFileDiagnostic: (d) => assert.fail(ts.flattenDiagnosticMessageText(d.messageText, " ")) })!;
  const host = ts.createCompilerHost(config.options);
  const { readFile, getSourceFile } = host;
  host.readFile = (f) => made.get(path.normalize(f)) ?? readFile(f);
  host.getSourceFile = (f, version, ...rest) => {
    const content = made.get(path.normalize(f));
    return content === undefined ? getSourceFile(f, version, ...rest) : ts.createSourceFile(f, content, version);
  };
  const program = ts.createProgram([path.join(PACKAGE_ROOT, file)], config.options, host);
  return ts.getPreEmitDiagnostics(program).map((d) => `${path.relative(PACKAGE_ROOT, d.file?.fileName ?? "").replaceAll("\\", "/")}: ${ts.flattenDiagnosticMessageText(d.messageText, " ")}`);
}

test("a new element or event does not compile until it is written by hand, and the message says where", () => {
  assert.deepEqual(compiled("src/html.ts", text), []);
  const element = compiled("src/html.ts", changed((v) => v.elements!.push({ name: "gauge", tag: 1003, level: 9, content: "text", fallback: "text", doc: "A gauge." })));
  assert.equal(element.length, 1, element.join("\n"));
  assert.match(element[0]!, /^src\/html\.ts: .*the element `gauge` has no HTML: write its case in shape\(\), in src\/html\.ts/);
  const event = compiled("src/events.ts", changed((v) => v.events!.push({ name: "drop", tag: 1003, level: 9, payload: "string", doc: "Typed." })));
  assert.ok(event.length > 0 && event.every((e) => e.startsWith("src/events.ts: ")), event.join("\n"));
  assert.match(event.join("\n"), /drop/);
});

test("the generator refuses what it cannot type, naming the entry", () => {
  const refuses = (change: (v: Record<string, unknown[]>) => void, pattern: RegExp) =>
    assert.throws(() => readVocabulary(changed(change)), pattern);
  refuses((v) => v.properties!.push({ name: "size", tag: 1051, level: 9, type: "number", doc: "" }), /size/);
  refuses((v) => v.properties!.push({ name: "mood", tag: 1053, level: 9, type: "enum:mood", doc: "" }), /mood/);
  refuses((v) => v.elements!.push({ name: "pic", tag: 1004, level: 9, content: "pixels", doc: "" }), /pic/);
  refuses((v) => v.elements!.push({ name: "box", tag: 1005, level: 9, content: "children", doc: "" }), /box/);
  refuses((v) => v.properties!.push({ name: "Bad-Name", tag: 1055, level: 9, type: "bool", doc: "" }), /Bad-Name/);
  refuses((v) => v.properties!.push({ name: "huge", tag: 2 ** 32, level: 3, type: "bool", doc: "" }), /huge/);
  // A URL's list may name no other shape of scheme, and no character that ends an attribute or is read as another.
  const urls = (change: (u: { schemes: string[]; characters: string }) => void) => (v: Record<string, unknown>) => change(v.urls as { schemes: string[]; characters: string });
  refuses(urls((u) => u.schemes.push("FTP")), /FTP/);
  refuses(urls((u) => (u.characters += '"')), /character/);
  refuses((v) => delete v.urls, /urls/);
  // A fallback an older reader cannot draw in its place: none of that name, or one that holds other content.
  refuses((v) => v.elements!.push({ name: "pic", tag: 1004, level: 9, content: "text", fallback: "photo", doc: "" }), /pic/);
  refuses((v) => v.elements!.push({ name: "pic", tag: 1004, level: 9, content: "text", fallback: "box", doc: "" }), /pic/);
  refuses((v) => v.properties!.push({ name: "twin", tag: 1, level: 3, type: "bool", doc: "" }), /property tag `1`/);
});
