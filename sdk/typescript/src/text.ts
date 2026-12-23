// The text forms (`docs/VIEW.md`, section 10): operations as lines, and a tree's canonical
// dump. The conformance vectors are written in them; a test reads the vectors with this
// module, and the cross-language tests compare dumps.

import { ViewError } from "./errors.js";
import type { Op, PropEntry } from "./ops.js";
import { elementOfTag, propOfTag, propsInOrder, type Tree } from "./tree.js";
import { urlProblem } from "./url.js";
import { enumName, formatF32, length, type Value } from "./values.js";
import { ELEMENTS, ENUMS, OPERATIONS, PROPERTIES, type EnumName, type PropName } from "./vocab.js";
import { fromHex, toHex } from "./wire.js";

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

/** An operation as one line. */
export function formatOp(op: Op): string {
  switch (op.op) {
    case "create":
      return `create ${op.id} ${elementText(op.element)}${op.fallback !== 0 ? ` fallback=${elementText(op.fallback)}` : ""}`;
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
    case "unknown":
      return `?${op.tag} x"${toHex(op.payload)}"`;
  }
}

/** A tree's canonical dump: one line per node in document order, each ending in a line break. */
export function dump(tree: Tree): string {
  let out = "";
  for (const [id, node, depth] of tree.walk()) {
    out += "  ".repeat(depth - 1) + `${id} ${elementText(node.kind.element)}`;
    if (node.kind.fallback !== 0) out += ` fallback=${elementText(node.kind.fallback)}`;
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
