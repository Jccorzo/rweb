// Writes the package's tables from the view format's vocabulary file
// (crates/rweb-view/vocabulary.json), the one definition of every tag:
//
//   src/vocab.ts      the tables and the value types of every property
//   src/elements.ts   one builder per element, one length helper per unit
//
// `node dist/scripts/generate-vocabulary.js` writes them; with `--check` it writes nothing and
// fails when either file is not what the vocabulary gives (a test does the same). Whatever the
// file holds is taken: a new element, property, enumerated value, event or command needs
// nothing but running this again. A new kind of value (a property type other than bool,
// length, color, string, count, url and enum:<name>) or of content (other than children and text)
// needs an encoder for it, so it is refused here with the entry named.

import { readFileSync, writeFileSync, renameSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

/** The package's root folder (this file runs from `dist/scripts/`). */
export const PACKAGE_ROOT = join(dirname(fileURLToPath(import.meta.url)), "..", "..");

/** Where the vocabulary file is, from the package's root. */
export const VOCABULARY = join(PACKAGE_ROOT, "..", "..", "crates", "rweb-view", "vocabulary.json");

const VALUE_TYPES = ["bool", "length", "color", "string", "count", "url"] as const;
const CONTENTS = ["children", "text"] as const;

/** Words a function cannot be named in JavaScript: a builder of such an element gets `_`. */
const RESERVED = new Set(
  (
    "break case catch class const continue debugger default delete do else enum export extends " +
    "false finally for function if import in instanceof new null return super switch this throw " +
    "true try typeof var void while with yield let static implements interface package private " +
    "protected public await arguments eval"
  ).split(" "),
);

interface Entry {
  name: string;
  level: number;
  doc: string;
}

interface Vocabulary {
  level: number;
  urls: { schemes: string[]; characters: string };
  behaviours: Behaviours;
  operations: (Entry & { tag: number; payload: string })[];
  elements: (Entry & { tag: number; content: string; fallback?: string })[];
  enums: (Entry & { values: (Entry & { value: number })[] })[];
  properties: (Entry & { tag: number; type: string })[];
  events: (Entry & { tag: number; payload: string })[];
  commands: (Entry & { tag: number; payload: string; capability: string })[];
}

/** The lists of what a page declares and the browser carries out by itself (`docs/VIEW.md`, section 17). */
interface Behaviours {
  states: { name: string; doc: string }[];
  styles: string[];
  maxQuietTime: number;
  shortcutKeys: string[];
  typedShortcutKeys: string[];
  reservedKeys: { chord: string; by: string }[];
}

/** Who may do something with a key a page may not bind. */
const KEY_OWNERS = ["browser", "page", "web"];

class VocabularyError extends Error {}

function fail(message: string): never {
  throw new VocabularyError(`vocabulary.json: ${message}`);
}

function isObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function u32(v: unknown, what: string): number {
  if (typeof v !== "number" || !Number.isInteger(v) || v < 0 || v > 0xffff_ffff) {
    fail(`${what} is not an unsigned 32-bit integer`);
  }
  return v;
}

function str(v: unknown, what: string): string {
  if (typeof v !== "string") fail(`${what} is not a string`);
  return v;
}

function ident(v: unknown, what: string): string {
  const s = str(v, what);
  if (!/^[a-z][a-z0-9_]*$/.test(s)) fail(`${what} \`${s}\` is not a lowercase identifier`);
  return s;
}

function list(v: Record<string, unknown>, key: string): Record<string, unknown>[] {
  const l = v[key];
  if (!Array.isArray(l) || !l.every(isObject)) fail(`\`${key}\` is not a list of objects`);
  return l as Record<string, unknown>[];
}

function entry(e: Record<string, unknown>, what: string): Entry {
  const name = ident(e["name"], `a name in ${what}`);
  return { name, level: u32(e["level"], `the level of ${what} \`${name}\``), doc: str(e["doc"], `the doc of ${what} \`${name}\``) };
}

function unique(names: string[], what: string): void {
  const seen = new Set<string>();
  for (const n of names) {
    if (seen.has(n)) fail(`${what} \`${n}\` is given twice`);
    seen.add(n);
  }
}

function names(v: Record<string, unknown>, key: string, what: string): string[] {
  const l = v[key];
  if (!Array.isArray(l)) fail(`\`${key}\` is not a list`);
  return l.map((s) => ident(s, what));
}

/** Reads the lists of `behaviours`: every state has a property of its own for every style. */
function readBehaviours(v: unknown, properties: readonly { name: string }[]): Behaviours {
  if (!isObject(v)) fail("`behaviours` is not an object");
  const states = list(v, "states").map((s) => {
    const name = ident(s["name"], "a name in states");
    return { name, doc: str(s["doc"], `the doc of state \`${name}\``) };
  });
  const styles = names(v, "state_styles", "a style of states");
  unique(states.map((s) => s.name), "state");
  unique(styles, "style of states");
  for (const s of states) {
    for (const style of styles) {
      if (!properties.some((p) => p.name === `${s.name}_${style}`)) fail(`state \`${s.name}\` has no property \`${s.name}_${style}\``);
    }
  }
  const keys = (key: string): string[] => {
    const l = v[key];
    if (!Array.isArray(l)) fail(`\`${key}\` is not a list`);
    return l.map((k) => str(k, `a key in \`${key}\``));
  };
  const reservedKeys = list(v, "reserved_keys").map((k) => {
    const chord = str(k["chord"], "a reserved key");
    const by = ident(k["by"], `who takes \`${chord}\``);
    if (!KEY_OWNERS.includes(by)) fail(`\`${chord}\` is taken by \`${by}\`, which is none of ${KEY_OWNERS.join(", ")}`);
    return { chord, by };
  });
  unique(reservedKeys.map((k) => k.chord), "reserved key");
  return {
    states,
    styles,
    maxQuietTime: u32(v["max_quiet_time"], "`max_quiet_time`"),
    shortcutKeys: keys("shortcut_keys"),
    typedShortcutKeys: keys("typed_shortcut_keys"),
    reservedKeys,
  };
}

/** Reads and checks the vocabulary file's text. */
export function readVocabulary(text: string): Vocabulary {
  const v: unknown = JSON.parse(text);
  if (!isObject(v)) fail("not an object");
  const urls = v["urls"];
  if (!isObject(urls) || !Array.isArray(urls["schemes"])) fail("`urls` has no list of schemes");
  const schemes = urls["schemes"].map((s) => {
    const scheme = str(s, "a URL scheme");
    if (!/^[a-z][a-z0-9+.-]*$/.test(scheme)) fail(`the URL scheme \`${scheme}\` is not one in lower case`);
    return scheme;
  });
  unique(schemes, "URL scheme");
  const characters = str(urls["characters"], "the characters of a URL");
  if (!/^[!-~]*$/.test(characters) || /[A-Za-z0-9"<>\\^`{|}]/.test(characters)) fail("`urls` allows a character no URL holds as it is");
  const operations = list(v, "operations").map((e) => {
    const base = entry(e, "operations");
    return {
      ...base,
      tag: u32(e["tag"], `the tag of operation \`${base.name}\``),
      payload: str(e["payload"], `the payload of operation \`${base.name}\``),
    };
  });
  const elements = list(v, "elements").map((e) => {
    const base = entry(e, "elements");
    const content = str(e["content"], `the content of element \`${base.name}\``);
    if (!(CONTENTS as readonly string[]).includes(content)) {
      fail(`element \`${base.name}\` holds \`${content}\`, which this package cannot build`);
    }
    const fallback = e["fallback"] === undefined ? {} : { fallback: str(e["fallback"], `the fallback of element \`${base.name}\``) };
    return { ...base, tag: u32(e["tag"], `the tag of element \`${base.name}\``), content, ...fallback };
  });
  for (const e of elements) {
    // What an older reader draws instead holds what the element holds, and is an element of its own.
    if (!("fallback" in e)) continue;
    const f = elements.find((x) => x.name === e.fallback);
    if (f === undefined || "fallback" in f || f.content !== e.content) {
      fail(`element \`${e.name}\` has the fallback \`${e.fallback}\`, which is not an element without a fallback that holds ${e.content}`);
    }
  }
  const enums = list(v, "enums").map((e) => ({
    ...entry(e, "enums"),
    values: list(e, "values").map((x) => {
      const base = entry(x, "enum values");
      return { ...base, value: u32(x["value"], `the number of enumerated value \`${base.name}\``) };
    }),
  }));
  const enumNames = new Set(enums.map((e) => e.name));
  const properties = list(v, "properties").map((e) => {
    const base = entry(e, "properties");
    const type = str(e["type"], `the type of property \`${base.name}\``);
    const en = type.startsWith("enum:") ? type.slice(5) : undefined;
    if (en !== undefined ? !enumNames.has(en) : !(VALUE_TYPES as readonly string[]).includes(type)) {
      fail(`property \`${base.name}\` has type \`${type}\`, which this package cannot encode`);
    }
    return { ...base, tag: u32(e["tag"], `the tag of property \`${base.name}\``), type };
  });
  const events = list(v, "events").map((e) => {
    const base = entry(e, "events");
    return {
      ...base,
      tag: u32(e["tag"], `the tag of event \`${base.name}\``),
      payload: str(e["payload"], `the payload of event \`${base.name}\``),
    };
  });
  const commands = list(v, "commands").map((e) => {
    const base = entry(e, "commands");
    return {
      ...base,
      tag: u32(e["tag"], `the tag of command \`${base.name}\``),
      payload: str(e["payload"], `the payload of command \`${base.name}\``),
      capability: str(e["capability"], `the capability of command \`${base.name}\``),
    };
  });
  unique(operations.map((o) => o.name).concat(commands.map((c) => c.name)), "operation or command");
  unique(elements.map((e) => e.name), "element");
  unique(enums.map((e) => e.name), "enum");
  unique(properties.map((p) => p.name), "property");
  unique(events.map((e) => e.name), "event");
  for (const e of enums) unique(e.values.map((x) => x.name), `value of enum ${e.name}`);
  const tags = (xs: { name: string; tag: number }[], what: string) => unique(xs.map((x) => String(x.tag)), `${what} tag`);
  tags([...operations, ...commands], "operation or command");
  tags(elements, "element");
  tags(properties, "property");
  tags(events, "event");
  for (const e of enums) unique(e.values.map((x) => String(x.value)), `value number of enum ${e.name}`);
  const behaviours = readBehaviours(v["behaviours"], properties);
  return { level: u32(v["level"], "the level"), urls: { schemes, characters }, behaviours, operations, elements, enums, properties, events, commands };
}

/** `s` inside a `/** … *\/` comment. */
function doc(s: string, indent = ""): string {
  return `${indent}/** ${s.replaceAll("*/", "*\\/")} */\n`;
}

function q(s: string): string {
  return JSON.stringify(s);
}

const HEADER =
  "// Generated from crates/rweb-view/vocabulary.json by scripts/generate-vocabulary.ts. Do not edit:\n" +
  "// change the vocabulary file and run `npm run generate`.\n";

function tsType(type: string): string {
  if (type.startsWith("enum:")) return `EnumValueName<${q(type.slice(5))}>`;
  switch (type) {
    case "bool":
      return "boolean";
    case "length":
      return "Length";
    case "color":
      return "Color";
    case "count":
      return "number";
    default:
      return "string";
  }
}

function vocabFile(v: Vocabulary): string {
  let out = HEADER + "\n";
  out += 'import type { Color, Length } from "./values.js";\n\n';
  out += doc("The vocabulary level of this table: what a page built with it needs at most.");
  out += `export const LEVEL = ${v.level};\n\n`;

  out += doc("The schemes a URL that is not relative may have, in lower case.");
  out += `export const URL_SCHEMES: readonly string[] = ${JSON.stringify(v.urls.schemes).replaceAll(",", ", ")};\n`;
  out += doc("The characters a URL holds as they are, besides ASCII letters and digits.");
  out += `export const URL_CHARACTERS = ${q(v.urls.characters)};\n\n`;

  out += doc("The operations: record tags of a batch.");
  out += "export const OPERATIONS = {\n";
  for (const o of v.operations) out += doc(o.doc, "  ") + `  ${o.name}: { tag: ${o.tag}, level: ${o.level}, payload: ${q(o.payload)} },\n`;
  out += "} as const;\n\n";
  out += doc("The name of an operation.");
  out += "export type OperationName = keyof typeof OPERATIONS;\n\n";

  out += doc("The elements: what a node is, and for some, the element a reader that does not know them draws instead.");
  out += "export const ELEMENTS = {\n";
  for (const e of v.elements) {
    const fallback = e.fallback === undefined ? "" : `, fallback: ${q(e.fallback)}`;
    out += doc(e.doc, "  ") + `  ${e.name}: { tag: ${e.tag}, level: ${e.level}, content: ${q(e.content)}${fallback} },\n`;
  }
  out += "} as const;\n\n";
  out += doc("The name of an element.");
  out += "export type ElementName = keyof typeof ELEMENTS;\n\n";

  out += doc("The enumerated values, by enum, each with its number.");
  out += "export const ENUMS = {\n";
  for (const e of v.enums) {
    out += doc(e.doc, "  ") + `  ${e.name}: {\n`;
    for (const x of e.values) out += doc(x.doc, "    ") + `    ${x.name}: { value: ${x.value}, level: ${x.level} },\n`;
    out += "  },\n";
  }
  out += "} as const;\n\n";
  out += doc("The name of an enum.");
  out += "export type EnumName = keyof typeof ENUMS;\n";
  out += doc("The name of a value of enum `E`.");
  out += "export type EnumValueName<E extends EnumName> = keyof (typeof ENUMS)[E] & string;\n\n";

  out += doc("The properties: their tags and value types.");
  out += "export const PROPERTIES = {\n";
  for (const p of v.properties) {
    const ty = p.type.startsWith("enum:") ? `type: "enum", enum: ${q(p.type.slice(5))}` : `type: ${q(p.type)}`;
    out += doc(p.doc, "  ") + `  ${p.name}: { tag: ${p.tag}, level: ${p.level}, ${ty} },\n`;
  }
  out += "} as const;\n\n";
  out += doc("The name of a property.");
  out += "export type PropName = keyof typeof PROPERTIES;\n\n";

  out += doc("The value each property takes.");
  out += "export interface PropValues {\n";
  for (const p of v.properties) out += doc(p.doc, "  ") + `  ${p.name}: ${tsType(p.type)};\n`;
  out += "}\n\n";

  out += doc("The events: record tags of an event sequence, which readers send back.");
  out += "export const EVENTS = {\n";
  for (const e of v.events) out += doc(e.doc, "  ") + `  ${e.name}: { tag: ${e.tag}, level: ${e.level}, payload: ${q(e.payload)} },\n`;
  out += "} as const;\n\n";
  out += doc("The name of an event.");
  out += "export type EventName = keyof typeof EVENTS;\n\n";

  out += doc("The commands a guest page sends (they share the operations' tag space).");
  out += "export const COMMANDS = {\n";
  for (const c of v.commands) {
    out += doc(c.doc, "  ") + `  ${c.name}: { tag: ${c.tag}, level: ${c.level}, payload: ${q(c.payload)}, capability: ${q(c.capability)} },\n`;
  }
  out += "} as const;\n\n";
  return out + behavioursTables(v.behaviours);
}

function behavioursTables(b: Behaviours): string {
  let out = doc("The states a node's look may differ in, in the order they are laid over each other.");
  out += `export const STATES = ${JSON.stringify(b.states.map((s) => s.name)).replaceAll(",", ", ")} as const;\n`;
  out += doc("The style properties each state may set, each by a property `<state>_<style>`.");
  out += `export const STATE_STYLES = ${JSON.stringify(b.styles).replaceAll(",", ", ")} as const;\n`;
  out += doc("The longest `quiet_time` a text input may ask for, in milliseconds.");
  out += `export const MAX_QUIET_TIME = ${b.maxQuietTime};\n`;
  const keys = (l: readonly string[]) => JSON.stringify(l).replaceAll('","', '", "');
  out += doc("The keys a `shortcut` may name, with or without `shift-`.");
  out += `export const SHORTCUT_KEYS: readonly string[] = ${keys(b.shortcutKeys)};\n`;
  out += doc("The keys a `shortcut` may name by the character they type, so without `shift-`.");
  out += `export const TYPED_SHORTCUT_KEYS: readonly string[] = ${keys(b.typedShortcutKeys)};\n`;
  out += doc("The keys a page may not bind, each with who does something with it.");
  out += "export const RESERVED_KEYS: ReadonlyMap<string, \"browser\" | \"page\" | \"web\"> = new Map([\n";
  for (const k of b.reservedKeys) out += `  [${q(k.chord)}, ${q(k.by)}],\n`;
  out += "]);\n";
  return out;
}

function builderName(name: string): string {
  return RESERVED.has(name) ? `${name}_` : name;
}

function elementsFile(v: Vocabulary): string {
  let out = HEADER + "\n";
  out += 'import { element, type Desc, type Props } from "./build.js";\n';
  out += 'import { length, type Length } from "./values.js";\n';
  for (const e of v.elements) {
    out += "\n" + doc(e.doc);
    const fn = builderName(e.name);
    if (e.content === "children") {
      out += `export function ${fn}(props: Props = {}, ...children: Desc[]): Desc {\n`;
      out += `  return element(${q(e.name)}, props, children);\n}\n`;
    } else {
      out += `export function ${fn}(text: string, props: Props = {}): Desc {\n`;
      out += `  return element(${q(e.name)}, props, text);\n}\n`;
    }
  }
  const unit = v.enums.find((e) => e.name === "unit");
  for (const u of unit?.values ?? []) {
    out += "\n" + doc(`A length of \`value\` in ${u.name}: ${u.doc}`);
    out += `export function ${builderName(u.name)}(value: number): Length {\n`;
    out += `  return length(value, ${q(u.name)});\n}\n`;
  }
  return out;
}

/** The generated files, by path from the package's root, for the vocabulary file's text. */
export function generate(text: string): Map<string, string> {
  const v = readVocabulary(text);
  return new Map([
    ["src/vocab.ts", vocabFile(v)],
    ["src/elements.ts", elementsFile(v)],
  ]);
}

/** Each generated file whose committed text is not what the vocabulary gives. */
export function stale(): string[] {
  const out: string[] = [];
  for (const [path, text] of generate(readFileSync(VOCABULARY, "utf8"))) {
    let current = "";
    try {
      current = readFileSync(join(PACKAGE_ROOT, path), "utf8");
    } catch {
      // A missing file is stale.
    }
    if (current !== text) out.push(path);
  }
  return out;
}

function main(args: string[]): number {
  if (args.includes("--check")) {
    const files = stale();
    if (files.length > 0) {
      console.error(`stale: ${files.join(", ")}; run \`npm run generate\``);
      return 1;
    }
    return 0;
  }
  for (const [path, text] of generate(readFileSync(VOCABULARY, "utf8"))) {
    // Whole or not at all: a temporary file, then a rename over the old one.
    const target = join(PACKAGE_ROOT, path);
    writeFileSync(`${target}.tmp`, text);
    renameSync(`${target}.tmp`, target);
  }
  return 0;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  process.exitCode = main(process.argv.slice(2));
}
