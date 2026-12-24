// Property values (`docs/VIEW.md`, section 2): what an author gives, checked when it is made,
// and the one form each takes in a tree, in bytes and in the text forms.

import { ViewError, type ViewErrorCode } from "./errors.js";
import type { Limits } from "./limits.js";
import { safeUrl, urlProblem } from "./url.js";
import { ENUMS, PROPERTIES, type EnumName, type EnumValueName, type PropName } from "./vocab.js";
import { ByteReader, ByteWriter, utf8, utf8Length } from "./wire.js";

/**
 * A length: a unit and a number. The number is a binary32 (as the format carries it), finite
 * and not negative; negative zero is zero, so a length has one encoding.
 */
export interface Length {
  readonly unit: EnumValueName<"unit">;
  readonly value: number;
}

/** A color: red, green, blue and alpha, each a whole number from 0 to 255 (alpha 255 is opaque). */
export interface Color {
  readonly r: number;
  readonly g: number;
  readonly b: number;
  readonly a: number;
}

/** A length of `value` in `unit`, as a binary32. Refused (`bad_value`) when it is not finite or is negative, as a binary32. */
export function length(value: number, unit: EnumValueName<"unit">): Length {
  if (typeof value !== "number" || !Object.hasOwn(ENUMS.unit, unit)) {
    throw new ViewError("bad_value", `a length is a number and a unit, not ${String(value)} ${String(unit)}`);
  }
  const v = Math.fround(value);
  if (!Number.isFinite(v) || v < 0) {
    throw new ViewError("bad_value", `a length is finite and not negative, not ${value}`);
  }
  // `-0 + 0` is `+0`; every other value is unchanged.
  return Object.freeze({ unit, value: v + 0 });
}

/** The color `r`, `g`, `b`, `a` (whole numbers from 0 to 255; `a` 255, opaque, by default). */
export function rgba(r: number, g: number, b: number, a = 255): Color {
  for (const [name, c] of [["red", r], ["green", g], ["blue", b], ["alpha", a]] as const) {
    if (!Number.isInteger(c) || c < 0 || c > 255) {
      throw new ViewError("bad_value", `a color's ${name} is a whole number from 0 to 255, not ${c}`);
    }
  }
  return Object.freeze({ r, g, b, a });
}

/** The color written `#rgb`, `#rrggbb` or `#rrggbbaa` (hex digits in either case). */
export function color(hex: string): Color {
  const m = /^#([0-9a-fA-F]+)$/.exec(hex);
  const d = m?.[1] ?? "";
  const n = (s: string) => parseInt(s, 16);
  switch (d.length) {
    case 3:
      return rgba(n(d[0]!.repeat(2)), n(d[1]!.repeat(2)), n(d[2]!.repeat(2)));
    case 6:
      return rgba(n(d.slice(0, 2)), n(d.slice(2, 4)), n(d.slice(4, 6)));
    case 8:
      return rgba(n(d.slice(0, 2)), n(d.slice(2, 4)), n(d.slice(4, 6)), n(d.slice(6, 8)));
    default:
      throw new ViewError("bad_value", `a color is written #rgb, #rrggbb or #rrggbbaa, not ${JSON.stringify(hex)}`);
  }
}

/**
 * A value as a tree holds it: by type, with enumerated values and units as their numbers. One
 * value has one form, so two values are equal when their fields are.
 */
export type Value =
  | { readonly type: "bool"; readonly value: boolean }
  | { readonly type: "length"; readonly unit: number; readonly value: number }
  | { readonly type: "color"; readonly rgba: number }
  | { readonly type: "string"; readonly value: string }
  | { readonly type: "url"; readonly value: string }
  | { readonly type: "count"; readonly value: number }
  | { readonly type: "enum"; readonly enum: EnumName; readonly value: number };

/**
 * What a use of a template fills a hole with (`docs/VIEW.md`, section 20): a value that is not yet
 * of a property, so an enumerated one is a number, whichever enum the property it goes into takes.
 */
export type HoleValue = Exclude<Value, { readonly type: "enum" }> | { readonly type: "enum"; readonly value: number };

/** Whether two values are the same value. */
export function sameValue(a: Value, b: Value): boolean {
  switch (a.type) {
    case "bool":
    case "string":
    case "url":
    case "count":
      return b.type === a.type && b.value === a.value;
    case "length":
      return b.type === "length" && b.unit === a.unit && Object.is(b.value, a.value);
    case "color":
      return b.type === "color" && b.rgba === a.rgba;
    case "enum":
      return b.type === "enum" && b.enum === a.enum && b.value === a.value;
  }
}

/** The name of value number `n` of enum `e`, if this vocabulary has it. */
export function enumName(e: EnumName, n: number): string | undefined {
  for (const [name, v] of Object.entries(ENUMS[e])) if (v.value === n) return name;
  return undefined;
}

/** What property `prop` holds when an author gives it `given`; refused when `given` is not a value of its type. */
export function toValue(prop: PropName, given: unknown): Value {
  const p = PROPERTIES[prop] as { type: string; enum?: EnumName };
  const wrong = () =>
    new ViewError("bad_value", `property \`${prop}\` takes ${p.type === "enum" ? `a value of enum ${p.enum}` : `a ${p.type}`}, not ${describe(given)}`);
  switch (p.type) {
    case "bool":
      if (typeof given !== "boolean") throw wrong();
      return { type: "bool", value: given };
    case "string":
      if (typeof given !== "string") throw wrong();
      if (!given.isWellFormed()) throw new ViewError("invalid_utf8", `property \`${prop}\` holds a lone surrogate, which UTF-8 cannot carry`);
      return { type: "string", value: given };
    case "url": {
      if (typeof given !== "string") throw wrong();
      if (!given.isWellFormed()) throw new ViewError("invalid_utf8", `property \`${prop}\` holds a lone surrogate, which UTF-8 cannot carry`);
      // As an author writes it: what a URL cannot hold is encoded or dropped first.
      const url = safeUrl(given);
      const why = urlProblem(url ?? given);
      if (url === undefined || why !== undefined) throw new ViewError("bad_url", `property \`${prop}\` is not a URL it may be: ${why ?? "its scheme"}, not ${describe(given)}`);
      return { type: "url", value: url };
    }
    case "count":
      if (typeof given !== "number" || !Number.isInteger(given) || given < 0 || given > 0xffff_ffff) throw wrong();
      // `-0 + 0` is `0`.
      return { type: "count", value: given + 0 };
    case "length": {
      if (typeof given !== "object" || given === null) throw wrong();
      const l = length((given as Length).value, (given as Length).unit);
      return { type: "length", unit: ENUMS.unit[l.unit].value, value: l.value };
    }
    case "color": {
      if (typeof given !== "object" || given === null) throw wrong();
      const c = given as Color;
      const v = rgba(c.r, c.g, c.b, c.a);
      return { type: "color", rgba: ((v.r << 24) | (v.g << 16) | (v.b << 8) | v.a) >>> 0 };
    }
    case "enum": {
      const e = p.enum!;
      const values = ENUMS[e] as Record<string, { value: number }>;
      if (typeof given !== "string" || !Object.hasOwn(values, given)) throw wrong();
      return { type: "enum", enum: e, value: values[given]!.value };
    }
    default:
      throw wrong();
  }
}

/** What an author gave, for a message. */
function describe(v: unknown): string {
  if (typeof v === "string") return JSON.stringify(v.length > 40 ? `${v.slice(0, 40)}…` : v);
  if (typeof v === "object" && v !== null) return "an object of another shape";
  return String(v);
}

/** Reads a value that is one integer and nothing more: it, or a refusal and where in the value it is. */
function decodeInteger(raw: Uint8Array): number | { readonly code: ViewErrorCode; readonly text: string; readonly at: number } {
  const r = new ByteReader(raw);
  try {
    const n = r.uleb();
    r.end();
    return n;
  } catch (err) {
    if (!(err instanceof ViewError)) throw err;
    return { code: err.code, text: err.text, at: err.offset ?? 0 };
  }
}

/** Whether `v` is a value property `prop` may hold (its type, and for an enum one it has). */
export function fitsProperty(prop: PropName, v: Value): boolean {
  const p = PROPERTIES[prop] as { type: string; enum?: EnumName };
  if (p.type === "enum") return v.type === "enum" && v.enum === p.enum;
  return v.type === p.type;
}

/** What a reader makes of a value's bytes: the value, `undefined` for one it cannot represent (a later vocabulary's enumerated value or unit, which clears the property), or a refusal and where in the value it is. */
export type Decoded = { readonly value: Value | undefined } | { readonly code: ViewErrorCode; readonly text: string; readonly at: number };

const strictUtf8 = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

/** Reads the bytes `raw` of a value of property `prop` as `docs/VIEW.md` section 2 says. */
export function decodeValue(prop: PropName, raw: Uint8Array, limits: Limits): Decoded {
  const p = PROPERTIES[prop] as { type: string; enum?: EnumName };
  const bad = (text: string, at = 0): Decoded => ({ code: "bad_value", text, at });
  switch (p.type) {
    case "bool":
      return raw.length === 1 && raw[0]! <= 1 ? { value: { type: "bool", value: raw[0] === 1 } } : bad("a bool is one byte, 0 or 1");
    case "color":
      return raw.length === 4
        ? { value: { type: "color", rgba: ((raw[0]! << 24) | (raw[1]! << 16) | (raw[2]! << 8) | raw[3]!) >>> 0 } }
        : bad("a color is four bytes");
    case "length": {
      if (raw.length !== 5) return bad("a length is five bytes");
      const v = new DataView(raw.buffer, raw.byteOffset, 5).getFloat32(1, true);
      if (!Number.isFinite(v) || v < 0 || Object.is(v, -0)) return bad("a length is finite and not negative");
      const unit = raw[0]!;
      return { value: enumName("unit", unit) === undefined ? undefined : { type: "length", unit, value: v } };
    }
    case "string":
    case "url": {
      const [max, code] = p.type === "url" ? ([limits.maxUrlBytes, "url_too_long"] as const) : ([limits.maxValueBytes, "value_too_long"] as const);
      if (raw.length > max) return { code, text: `${raw.length} bytes, over the limit of ${max}`, at: 0 };
      let value;
      try {
        value = strictUtf8.decode(raw);
      } catch {
        return { code: "invalid_utf8", text: "not UTF-8", at: 0 };
      }
      const why = p.type === "url" ? urlProblem(value) : undefined;
      return why === undefined ? { value: { type: p.type, value } } : { code: "bad_url", text: why, at: 0 };
    }
    case "count": {
      const n = decodeInteger(raw);
      return typeof n === "number" ? { value: { type: "count", value: n } } : n;
    }
    case "enum": {
      const n = decodeInteger(raw);
      if (typeof n !== "number") return n;
      return { value: enumName(p.enum!, n) === undefined ? undefined : { type: "enum", enum: p.enum!, value: n } };
    }
    default:
      return bad(`no reader for type ${p.type}`);
  }
}

/** What a reader makes of what a property record of `prop` has, a value or its bytes: as `decodeValue` says, the refusal naming the property. */
export function readEntry(prop: PropName, p: { readonly value: Value } | { readonly raw: Uint8Array }, limits: Limits): Decoded {
  const refused = (code: ViewErrorCode, text: string): Decoded => ({ code, text: `property \`${prop}\` ${text}`, at: 0 });
  if ("raw" in p) {
    const d = decodeValue(prop, p.raw, limits);
    return "code" in d ? { ...d, text: `property \`${prop}\`: ${d.text}` } : d;
  }
  const v = p.value;
  if (!fitsProperty(prop, v)) return refused("bad_value", "does not take that value");
  if (v.type === "string") {
    if (!v.value.isWellFormed()) return refused("invalid_utf8", "holds a lone surrogate");
    const len = utf8Length(v.value);
    if (len > limits.maxValueBytes) return refused("value_too_long", `is ${len} bytes, over the limit of ${limits.maxValueBytes}`);
  }
  if (v.type === "url") {
    const len = utf8Length(v.value);
    if (len > limits.maxUrlBytes) return refused("url_too_long", `is ${len} bytes, over the limit of ${limits.maxUrlBytes}`);
    const why = urlProblem(v.value);
    if (why !== undefined) return refused("bad_url", `is not a URL it may be: ${why}`);
  }
  return { value: v };
}

/** Bytes of a value's payload. */
export function valueLength(v: HoleValue): number {
  switch (v.type) {
    case "bool":
      return 1;
    case "length":
      return 5;
    case "color":
      return 4;
    case "string":
    case "url":
      return utf8Length(v.value);
    case "count":
    case "enum": {
      let n = v.value;
      let len = 1;
      while (n >= 0x80) {
        n = Math.floor(n / 128);
        len += 1;
      }
      return len;
    }
  }
}

/** Writes a value's payload. */
export function writeValue(w: ByteWriter, v: HoleValue): void {
  switch (v.type) {
    case "bool":
      w.u8(v.value ? 1 : 0);
      return;
    case "length":
      w.u8(v.unit).f32le(v.value);
      return;
    case "color":
      w.u8(v.rgba >>> 24).u8(v.rgba >>> 16).u8(v.rgba >>> 8).u8(v.rgba);
      return;
    case "string":
    case "url":
      w.bytes(utf8(v.value));
      return;
    case "count":
    case "enum":
      w.uleb(v.value);
      return;
  }
}

// ---- binary32 as text -------------------------------------------------------------------

const scratch = new DataView(new ArrayBuffer(8));

function f32Bits(x: number): number {
  scratch.setFloat32(0, x);
  return scratch.getUint32(0);
}

function f32FromBits(bits: number): number {
  scratch.setUint32(0, bits);
  return scratch.getFloat32(0);
}

/** `x` (a finite number) exactly, as `m * 2 ** e`. */
function binary(x: number): { m: bigint; e: number } {
  scratch.setFloat64(0, x);
  const hi = scratch.getUint32(0);
  const lo = scratch.getUint32(4);
  const exp = (hi >>> 20) & 0x7ff;
  const frac = (BigInt(hi & 0xfffff) << 32n) | BigInt(lo);
  return exp === 0 ? { m: frac, e: -1074 } : { m: frac | (1n << 52n), e: exp - 1075 };
}

/** `-1`, `0` or `1` as the decimal `d * 10 ** k` is below, at or above the binary `b`. */
function compare(d: bigint, k: number, b: { m: bigint; e: number }): number {
  let l = d;
  let r = b.m;
  if (k >= 0) l *= 10n ** BigInt(k);
  else r *= 10n ** BigInt(-k);
  if (b.e >= 0) r <<= BigInt(b.e);
  else l <<= BigInt(-b.e);
  return l < r ? -1 : l > r ? 1 : 0;
}

/**
 * The shortest decimal that reads back as the binary32 `x` (positive and finite), written
 * without an exponent: what Rust's `Display` writes for an `f32`.
 */
function shortestPositive(x: number): string {
  const bits = f32Bits(x);
  const below = bits === 0 ? 0 : f32FromBits(bits - 1);
  const next = f32FromBits(bits + 1);
  // Where reading rounds to `x`: between the midpoints to its neighbours, both ends included
  // when its last bit is 0 (ties go to even).
  const low = binary((below + x) / 2);
  const high = binary(Number.isFinite(next) ? (x + next) / 2 : x + (x - below) / 2);
  const inclusive = (bits & 1) === 0;
  const reads = (d: bigint, k: number) => {
    const a = compare(d, k, low);
    const b = compare(d, k, high);
    return inclusive ? a >= 0 && b <= 0 : a > 0 && b < 0;
  };
  for (let p = 1; p <= 9; p++) {
    // The p-digit decimal nearest `x`, then its neighbours.
    const [mant, exp] = x.toExponential(p - 1).split("e") as [string, string];
    const digits = BigInt(mant.replace(".", ""));
    const k = Number(exp) - (p - 1);
    for (const d of [digits, digits - 1n, digits + 1n]) {
      if (d > 0n && reads(d, k)) return plain(d, k);
    }
  }
  // Nine significant digits always read back.
  const [mant, exp] = x.toExponential(8).split("e") as [string, string];
  return plain(BigInt(mant.replace(".", "")), Number(exp) - 8);
}

/** `d * 10 ** k` written out in full, without trailing zeros after a point. */
function plain(d: bigint, k: number): string {
  let s = d.toString();
  while (k < 0 && s.endsWith("0")) {
    s = s.slice(0, -1);
    k += 1;
  }
  if (k >= 0) return s + "0".repeat(k);
  const point = s.length + k;
  return point > 0 ? `${s.slice(0, point)}.${s.slice(point)}` : `0.${"0".repeat(-point)}${s}`;
}

/** A binary32 as the text forms and the HTML write it (`8`, `0.5`, `0.1`): the shortest decimal that reads back as the same binary32. */
export function formatF32(x: number): string {
  if (Object.is(x, -0)) return "-0";
  if (x === 0) return "0";
  if (Number.isNaN(x)) return "NaN";
  if (!Number.isFinite(x)) return x > 0 ? "inf" : "-inf";
  return x < 0 ? `-${shortestPositive(-x)}` : shortestPositive(x);
}
