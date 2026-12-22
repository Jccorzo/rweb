// Route patterns (`docs/PROTOCOL.md`, section 10): parsed and checked once, matched against a
// request's path exactly, ordered most specific first; captured values come as the path has
// them and, for code that reads them, percent-decoded with every escape checked.

import { SiteError } from "./errors.js";
import { PATH_PREFIX } from "./protocol.js";

/** One segment of a pattern. */
export type Segment =
  | { readonly kind: "literal"; readonly text: string }
  | { readonly kind: "param"; readonly name: string }
  | { readonly kind: "catch_all"; readonly name: string };

const LITERAL = /^[A-Za-z0-9._~-]+$/;
const IDENT = /^[A-Za-z_][A-Za-z0-9_]*$/;

/** A checked route pattern. */
export class RoutePattern {
  private constructor(
    /** The pattern as written. */
    readonly source: string,
    readonly segments: readonly Segment[],
  ) {}

  /** Parses and checks `source`; a pattern the protocol does not allow is a `SiteError` saying why and where. */
  static parse(source: string): RoutePattern {
    const fail = (offset: number, why: string) => new SiteError(`route \`${source}\`: ${why} (at byte ${offset})`);
    if (!source.startsWith("/")) throw fail(0, "a route starts with `/`");
    if (source.startsWith(PATH_PREFIX) || source === PATH_PREFIX.slice(0, -1)) throw fail(0, `routes under \`${PATH_PREFIX}\` are reserved`);
    if (source === "/") return new RoutePattern(source, []);
    const segments: Segment[] = [];
    const parts = source.slice(1).split("/");
    let offset = 1;
    parts.forEach((part, index) => {
      const last = index + 1 === parts.length;
      if (part.length === 0) throw fail(offset, "a route has no empty segment and no trailing `/`");
      if (part.startsWith("{") && part.endsWith("}") && part.length >= 2) {
        const inner = part.slice(1, -1);
        const catchAll = inner.startsWith("*");
        const name = catchAll ? inner.slice(1) : inner;
        if (!IDENT.test(name) || name === "_") throw fail(offset, `\`${name}\` is not a parameter name`);
        if (segments.some((s) => s.kind !== "literal" && s.name === name)) throw fail(offset, `parameter \`${name}\` appears twice`);
        if (catchAll && !last) throw fail(offset, `catch-all \`{*${name}}\` must be the last segment`);
        segments.push(catchAll ? { kind: "catch_all", name } : { kind: "param", name });
      } else {
        const brace = part.search(/[{}]/);
        if (brace >= 0) throw fail(offset + brace, "a parameter takes a whole segment");
        if (!LITERAL.test(part)) {
          const bad = [...part].find((c) => !LITERAL.test(c)) ?? "";
          throw fail(offset, `${JSON.stringify(bad)} cannot be in a route's literal text`);
        }
        segments.push({ kind: "literal", text: part });
      }
      offset += new TextEncoder().encode(part).length + 1;
    });
    return new RoutePattern(source, segments);
  }

  /** The parameter names, in order. */
  get paramNames(): string[] {
    return this.segments.flatMap((s) => (s.kind === "literal" ? [] : [s.name]));
  }

  /** The captured values of `path` (without its query), as the path has them; `undefined` when it does not match. Trailing slashes and empty segments match nothing. */
  match(path: string): Map<string, string> | undefined {
    if (!path.startsWith("/")) return undefined;
    const rest = path.slice(1);
    if (this.segments.length === 0) return rest.length === 0 ? new Map() : undefined;
    const parts = rest.split("/");
    const params = new Map<string, string>();
    let i = 0;
    for (const s of this.segments) {
      if (s.kind === "literal") {
        if (parts[i++] !== s.text) return undefined;
      } else if (s.kind === "param") {
        const v = parts[i++];
        if (v === undefined || v.length === 0) return undefined;
        params.set(s.name, v);
      } else {
        const remaining = parts.slice(i);
        i = parts.length;
        if (remaining.length === 0 || remaining.some((p) => p.length === 0)) return undefined;
        params.set(s.name, remaining.join("/"));
      }
    }
    return i === parts.length ? params : undefined;
  }
}

/** Orders patterns most specific first: segment by segment, a literal before a parameter before a catch-all (a shorter pattern first when one is a prefix of the other), then by their text. */
export function compareSpecificity(a: RoutePattern, b: RoutePattern): number {
  const rank = (s: Segment) => (s.kind === "literal" ? 0 : s.kind === "param" ? 1 : 2);
  const n = Math.min(a.segments.length, b.segments.length);
  for (let i = 0; i < n; i++) {
    const d = rank(a.segments[i]!) - rank(b.segments[i]!);
    if (d !== 0) return d;
  }
  if (a.segments.length !== b.segments.length) return a.segments.length - b.segments.length;
  return a.source < b.source ? -1 : a.source > b.source ? 1 : 0;
}

/** The longest captured value the package decodes, in bytes: Node's own bound on a request's head, which a path cannot pass. Longer ones are refused, not cut. */
export const MAX_PARAM_BYTES = 16 << 10;

/** Why a captured value was refused. */
export type ParamProblem = "bad_escape" | "not_utf8" | "too_long";

const strictDecoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

/** `value` with its `%XX` escapes decoded (two hex digits each), as UTF-8; `undefined` and why for a bad escape, bytes that are not UTF-8, or a value over `max` bytes. */
export function percentDecode(value: string, max = MAX_PARAM_BYTES): { ok: true; value: string } | { ok: false; problem: ParamProblem } {
  const raw = new TextEncoder().encode(value);
  if (raw.length > max) return { ok: false, problem: "too_long" };
  const out = new Uint8Array(raw.length);
  let n = 0;
  for (let i = 0; i < raw.length; i++) {
    const b = raw[i]!;
    if (b !== 0x25) {
      out[n++] = b;
      continue;
    }
    const hex = String.fromCharCode(raw[i + 1] ?? 0, raw[i + 2] ?? 0);
    if (!/^[0-9A-Fa-f]{2}$/.test(hex)) return { ok: false, problem: "bad_escape" };
    out[n++] = parseInt(hex, 16);
    i += 2;
  }
  try {
    return { ok: true, value: strictDecoder.decode(out.subarray(0, n)) };
  } catch {
    return { ok: false, problem: "not_utf8" };
  }
}
