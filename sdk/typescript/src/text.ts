// The text forms (`docs/VIEW.md`, section 10): operations as lines, and a tree's canonical
// dump. The conformance vectors are written in them; a test reads the vectors with this
// module, and the cross-language tests compare dumps.

import { ViewError } from "./errors.js";
import type { Op, PropEntry } from "./ops.js";
import { Template, type Hole, type PropSlot, type TemplateNode } from "./template.js";
import { elementOfTag, propOfTag, propsInOrder, type Tree } from "./tree.js";
import { urlProblem } from "./url.js";
import { enumName, formatF32, length, writeValue, type HoleValue, type Value } from "./values.js";
import { ELEMENTS, ENUMS, OPERATIONS, PROPERTIES, type EnumName, type PropName } from "./vocab.js";
import { ByteWriter, fromHex, toHex } from "./wire.js";

const OP_TAGS = new Set<number>(Object.values(OPERATIONS).map((o) => o.tag));

function elementText(tag: number): string {
  return elementOfTag(tag) ?? `?${tag}`;
}

function propText(tag: number): string {
  return propOfTag(tag) ?? `?${tag}`;
}

/** `s` quoted: `"`, `\` and control characters escaped. */
export function quoted(s: string): string {
  let out = '"';
  for (const c of s) {
    switch (c) {
      case '"':
        out += '\\"';
        break;
      case "\\":
        out += "\\\\";
        break;
      case "\n":
        out += "\\n";
        break;
      case "\r":
        out += "\\r";
        break;
      case "\t":
        out += "\\t";
        break;
      default:
        out += /^\p{Cc}$/u.test(c) ? `\\u{${c.codePointAt(0)!.toString(16)}}` : c;
    }
  }
  return out + '"';
}

/** A value in the text forms. */
export function formatValue(v: Value): string {
  switch (v.type) {
    case "bool":
    case "count":
      return String(v.value);
    case "length":
      return `${formatF32(v.value)}${enumName("unit", v.unit) ?? "?"}`;
    case "color":
      return `#${v.rgba.toString(16).padStart(8, "0")}`;
    case "string":
    case "url":
      return quoted(v.value);
    case "enum":
      return enumName(v.enum, v.value) ?? "?";
  }
}

function formatEntry(p: PropEntry): string {
  return `${propText(p.tag)}=${"raw" in p ? `x"${toHex(p.raw)}"` : formatValue(p.value)}`;
}

function formatKind(element: number, fallback: number): string {
  return `${elementText(element)}${fallback !== 0 ? ` fallback=${elementText(fallback)}` : ""}`;
}

/** What a use fills a hole with: as its type is written, after the type's name where another type is written the same. */
function formatHole(v: HoleValue): string {
  switch (v.type) {
    case "enum":
      return `enum:${v.value}`;
    case "url":
      return `url:${quoted(v.value)}`;
    case "length": {
      if (enumName("unit", v.unit) !== undefined) return formatValue(v);
      const w = new ByteWriter();
      writeValue(w, v);
      return `length:x"${toHex(w.finish())}"`;
    }
    default:
      return formatValue(v);
  }
}

function formatNode({ depth, element, fallback, text, props }: TemplateNode): string {
  const slots = props.map((p) => ("hole" in p ? `${propText(p.tag)}=$${p.hole}` : formatEntry(p)));
  if (text !== undefined) slots.unshift(typeof text === "string" ? quoted(text) : `$${text.hole}`);
  return [`${depth}:${formatKind(element, fallback)}`, ...slots].join(" ");
}

/** An operation as one line. */
export function formatOp(op: Op): string {
  switch (op.op) {
    case "create":
      return `create ${op.id} ${formatKind(op.element, op.fallback)}`;
    case "set":
      return [`set ${op.id}`, ...op.props.map(formatEntry)].join(" ");
    case "clear":
      return [`clear ${op.id}`, ...op.tags.map(propText)].join(" ");
    case "text":
      return `text ${op.id} ${quoted(op.text)}`;
    case "insert":
      return `insert ${op.parent} ${op.index} ${op.child}`;
    case "remove":
      return `remove ${op.id}`;
    case "root":
      return `root ${op.id}`;
    case "template":
      return [`template ${op.id} ${op.template.holes.length}`, ...op.template.nodes.map(formatNode)].join(" ");
    case "use_template": {
      const at = op.attach === "root" ? "root" : `${op.attach.parent} ${op.attach.index}`;
      return [`use_template ${op.template} ${op.first} ${at}`, ...op.values.map(formatHole)].join(" ");
    }
    case "unknown":
      return `?${op.tag} x"${toHex(op.payload)}"`;
  }
}

/** A tree's canonical dump: one line per node in document order, each ending in a line break. */
export function dump(tree: Tree): string {
  let out = "";
  for (const [id, node, depth] of tree.walk()) {
    out += "  ".repeat(depth - 1) + `${id} ${formatKind(node.kind.element, node.kind.fallback)}`;
    for (const [tag, value] of propsInOrder(node.props)) out += ` ${formatEntry({ tag, value })}`;
    if (node.text !== undefined) out += ` ${quoted(node.text)}`;
    out += "\n";
  }
  return out;
}

// ---- reading ------------------------------------------------------------------------------

function bad(line: string): ViewError {
  return new ViewError("bad_value", `cannot read \`${line}\``);
}

/** Splits a line into tokens at spaces outside double quotes; `undefined` for an unterminated string. */
function tokens(line: string): string[] | undefined {
  const out: string[] = [];
  let start = -1;
  let quoted = false;
  let escaped = false;
  for (let i = 0; i < line.length; i++) {
    const c = line[i]!;
    if (quoted) {
      if (escaped) escaped = false;
      else if (c === "\\") escaped = true;
      else if (c === '"') quoted = false;
      continue;
    }
    if (c === " " || c === "\t") {
      if (start >= 0) out.push(line.slice(start, i));
      start = -1;
    } else {
      if (start < 0) start = i;
      if (c === '"') quoted = true;
    }
  }
  if (quoted) return undefined;
  if (start >= 0) out.push(line.slice(start));
  return out;
}

/** Reads a string written by [`quoted`]: the whole of `token`. */
export function unquote(token: string): string | undefined {
  if (token.length < 2 || !token.startsWith('"') || !token.endsWith('"')) return undefined;
  const inner = [...token.slice(1, -1)];
  let out = "";
  for (let i = 0; i < inner.length; i++) {
    const c = inner[i]!;
    if (c === '"') return undefined;
    if (c !== "\\") {
      out += c;
      continue;
    }
    const e = inner[++i];
    switch (e) {
      case '"':
      case "\\":
        out += e;
        break;
      case "n":
        out += "\n";
        break;
      case "r":
        out += "\r";
        break;
      case "t":
        out += "\t";
        break;
      case "u": {
        if (inner[++i] !== "{") return undefined;
        let hex = "";
        for (;;) {
          const h = inner[++i];
          if (h === undefined) return undefined;
          if (h === "}") break;
          hex += h;
        }
        if (!/^[0-9a-fA-F]+$/.test(hex)) return undefined;
        const cp = parseInt(hex, 16);
        if (cp > 0x10ffff || (cp >= 0xd800 && cp <= 0xdfff)) return undefined;
        out += String.fromCodePoint(cp);
        break;
      }
      default:
        return undefined;
    }
  }
  return out;
}

function hexToken(token: string): Uint8Array | undefined {
  if (!token.startsWith('x"') || !token.endsWith('"') || token.length < 3) return undefined;
  return fromHex(token.slice(2, -1));
}

function decimal(token: string): number | undefined {
  if (!/^(0|[1-9][0-9]*)$/.test(token)) return undefined;
  const n = Number(token);
  return n <= 0xffff_ffff ? n : undefined;
}

/** A tag written as a name in `table`, or as `?tag` for one `table` does not hold. */
function tag(token: string, table: Record<string, { tag: number }>, known: (t: number) => boolean): number | undefined {
  if (token.startsWith("?")) {
    const t = decimal(token.slice(1));
    return t !== undefined && t !== 0 && !known(t) ? t : undefined;
  }
  return Object.hasOwn(table, token) ? table[token]!.tag : undefined;
}

function elementTag(token: string): number | undefined {
  return tag(token, ELEMENTS, (t) => elementOfTag(t) !== undefined);
}

function propTag(token: string): number | undefined {
  return tag(token, PROPERTIES, (t) => propOfTag(t) !== undefined);
}

function readValue(prop: PropName, token: string): Value | undefined {
  const p = PROPERTIES[prop] as { type: string; enum?: EnumName };
  switch (p.type) {
    case "bool":
      return token === "true" ? { type: "bool", value: true } : token === "false" ? { type: "bool", value: false } : undefined;
    case "string": {
      const s = unquote(token);
      return s === undefined ? undefined : { type: "string", value: s };
    }
    case "url": {
      const s = unquote(token);
      return s === undefined || urlProblem(s) !== undefined ? undefined : { type: "url", value: s };
    }
    case "count": {
      const n = decimal(token);
      return n === undefined ? undefined : { type: "count", value: n };
    }
    case "color":
      return /^#[0-9a-f]{8}$/.test(token) ? { type: "color", rgba: parseInt(token.slice(1), 16) >>> 0 } : undefined;
    case "length": {
      const m = /^([0-9.]+)([a-z_]+)$/.exec(token);
      const unit = m?.[2];
      if (m === null || unit === undefined || !Object.hasOwn(ENUMS.unit, unit)) return undefined;
      let l;
      try {
        l = length(Number(m[1]), unit as keyof typeof ENUMS.unit);
      } catch {
        return undefined;
      }
      const v: Value = { type: "length", unit: ENUMS.unit[l.unit].value, value: l.value };
      // Only the canonical spelling.
      return formatValue(v) === token ? v : undefined;
    }
    case "enum": {
      const values = ENUMS[p.enum!] as Record<string, { value: number }>;
      return Object.hasOwn(values, token) ? { type: "enum", enum: p.enum!, value: values[token]!.value } : undefined;
    }
    default:
      return undefined;
  }
}

function entry(token: string): PropEntry | undefined {
  const eq = token.indexOf("=");
  if (eq < 0) return undefined;
  const t = propTag(token.slice(0, eq));
  const value = token.slice(eq + 1);
  if (t === undefined) return undefined;
  const raw = hexToken(value);
  if (raw !== undefined) return { tag: t, raw };
  const prop = propOfTag(t);
  if (prop === undefined) return undefined;
  const v = readValue(prop, value);
  return v === undefined ? undefined : { tag: t, value: v };
}

/** The hole written `$1`. */
function hole(token: string): Hole | undefined {
  const n = token.startsWith("$") ? decimal(token.slice(1)) : undefined;
  return n === undefined ? undefined : { hole: n };
}

/** What a use fills a hole with, as `formatHole` writes it. */
function holeValue(token: string): HoleValue | undefined {
  if (token.startsWith("enum:")) {
    const n = decimal(token.slice("enum:".length));
    return n === undefined ? undefined : { type: "enum", value: n };
  }
  if (token.startsWith("length:")) {
    const raw = hexToken(token.slice("length:".length));
    if (raw?.length !== 5) return undefined;
    return { type: "length", unit: raw[0]!, value: new DataView(raw.buffer, raw.byteOffset).getFloat32(1, true) };
  }
  // Each of the others is written as no other type is, so the property only names the type.
  if (token.startsWith("url:")) return readValue("href", token.slice("url:".length));
  if (token.startsWith('"')) return readValue("key", token);
  if (token.startsWith("#")) return readValue("background", token);
  return readValue("bold", token) ?? readValue("row_index", token) ?? readValue("gap", token);
}

/** The nodes of a template, as `formatNode` writes them. */
function templateNodes(toks: readonly string[]): TemplateNode[] | undefined {
  const nodes: { depth: number; element: number; fallback: number; text?: string | Hole; props: PropSlot[] }[] = [];
  for (const token of toks) {
    const colon = token.indexOf(":");
    // A node starts with its depth, which nothing else does.
    if (colon >= 0 && /^[0-9]*$/.test(token.slice(0, colon))) {
      const [depth, element] = [decimal(token.slice(0, colon)), elementTag(token.slice(colon + 1))];
      if (depth === undefined || element === undefined) return undefined;
      nodes.push({ depth, element, fallback: 0, props: [] });
      continue;
    }
    const node = nodes.at(-1);
    if (node === undefined) return undefined;
    const noSlots = node.text === undefined && node.props.length === 0;
    if (token.startsWith("fallback=")) {
      const fallback = elementTag(token.slice("fallback=".length));
      if (fallback === undefined || node.fallback !== 0 || !noSlots) return undefined;
      node.fallback = fallback;
    } else if (token.startsWith('"') || token.startsWith("$")) {
      const text = hole(token) ?? unquote(token);
      if (text === undefined || !noSlots) return undefined;
      node.text = text;
    } else {
      const eq = token.indexOf("=");
      const [t, given] = [propTag(token.slice(0, Math.max(eq, 0))), hole(token.slice(eq + 1))];
      const p = t !== undefined && given !== undefined ? { tag: t, ...given } : entry(token);
      if (p === undefined) return undefined;
      node.props.push(p);
    }
  }
  return nodes;
}

/** The operation written as `line`. */
export function parseOp(line: string): Op {
  const toks = tokens(line);
  if (toks === undefined || toks.length === 0) throw bad(line);
  const [first, ...rest] = toks as [string, ...string[]];
  const id = (i: number) => {
    const n = decimal(rest[i] ?? "");
    if (n === undefined || n === 0) throw bad(line);
    return n;
  };
  const args = (n: number) => {
    if (rest.length !== n) throw bad(line);
  };
  const must = <T>(v: T | undefined): T => {
    if (v === undefined) throw bad(line);
    return v;
  };
  switch (first) {
    case "create": {
      if (rest.length !== 2 && rest.length !== 3) throw bad(line);
      const element = must(elementTag(rest[1]!));
      let fallback = 0;
      if (rest.length === 3) {
        const f = rest[2]!;
        if (!f.startsWith("fallback=")) throw bad(line);
        fallback = must(elementTag(f.slice("fallback=".length)));
      }
      return { op: "create", id: id(0), element, fallback };
    }
    case "set":
      return { op: "set", id: id(0), props: rest.slice(1).map((t) => must(entry(t))) };
    case "clear":
      return { op: "clear", id: id(0), tags: rest.slice(1).map((t) => must(propTag(t))) };
    case "text":
      args(2);
      return { op: "text", id: id(0), text: must(unquote(rest[1]!)) };
    case "insert":
      args(3);
      return { op: "insert", parent: id(0), index: must(decimal(rest[1]!)), child: id(2) };
    case "remove":
      args(1);
      return { op: "remove", id: id(0) };
    case "root":
      args(1);
      return { op: "root", id: id(0) };
    case "template": {
      const template = new Template(must(templateNodes(rest.slice(2))));
      if (template.holes.length !== decimal(rest[1] ?? "")) throw bad(line);
      return { op: "template", id: id(0), template };
    }
    case "use_template": {
      const root = rest[2] === "root";
      const attach = root ? "root" : { parent: id(2), index: must(decimal(rest[3] ?? "")) };
      return { op: "use_template", template: id(0), first: id(1), attach, values: rest.slice(root ? 3 : 4).map((t) => must(holeValue(t))) };
    }
    default: {
      args(1);
      const t = first.startsWith("?") ? decimal(first.slice(1)) : undefined;
      if (t === undefined || t === 0 || OP_TAGS.has(t)) throw bad(line);
      return { op: "unknown", tag: t, payload: must(hexToken(rest[0]!)) };
    }
  }
}

/** The operations written in `text`, one per line; blank lines and lines starting with `#` are left out. */
export function parseOps(text: string): Op[] {
  return text
    .split("\n")
    .map((l) => l.trim())
    .filter((l) => l.length > 0 && !l.startsWith("#"))
    .map(parseOp);
}
