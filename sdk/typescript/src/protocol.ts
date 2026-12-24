// The protocol's names and rules a page server needs (`docs/PROTOCOL.md`): media types,
// header names and values, the `Vary` of every page answer, content negotiation, the request
// mode, and the capability bits.

/** `Content-Type` of a frame stream. */
export const MEDIA_FRAME = "application/x-rweb-frame";
/** `Content-Type` of an events request (`docs/PROTOCOL.md`, section 11.2). */
export const MEDIA_INPUT = "application/x-rweb-input";
/** `Content-Type` of the answer to one. */
export const MEDIA_OUTPUT = "application/x-rweb-output";
/** `Content-Type` of a page's Markdown. */
export const MEDIA_MARKDOWN = "text/markdown; charset=utf-8";
/** `Content-Type` of a page's HTML. */
export const MEDIA_HTML = "text/html; charset=utf-8";
/** `Content-Type` of a short plain-text answer. */
export const MEDIA_TEXT = "text/plain; charset=utf-8";
/** `Content-Type` of a script of the wasm shell. */
export const MEDIA_SCRIPT = "text/javascript; charset=utf-8";
/** `Content-Type` of the wasm shell's module. */
export const MEDIA_WASM = "application/wasm";

/** Request header: which frames a frame request wants (`full` or `frame`). */
export const HEADER_MODE = "x-rweb-mode";
/** Request header: why a frame-only request is made (`ahead`). */
export const HEADER_PURPOSE = "x-rweb-purpose";
/** Request header: the guest modules of the origin a client holds. */
export const HEADER_GUESTS = "x-rweb-guests";
/** Request header: the page an events request is for, by its token. */
export const HEADER_PAGE = "x-rweb-page";
/** Request header: an events request's number. */
export const HEADER_SEQ = "x-rweb-seq";
/** Request header: the client leaves the page. */
export const HEADER_LEAVE = "x-rweb-leave";
/** Request header of a held request: the number of the client's last events request. */
export const HEADER_WAIT = "x-rweb-wait";
/** Request header: how many outputs the client has applied since its last events request. */
export const HEADER_TAKEN = "x-rweb-taken";
/** The `X-Rweb-Purpose` value of a fetch ahead of a navigation. */
export const PURPOSE_AHEAD = "ahead";

/** The `Vary` value of every page answer. */
export const VARY_PAGE = "Accept, X-Rweb-Mode, X-Rweb-Purpose, X-Rweb-Guests";

/** Every path the protocol itself serves starts with this; routes of a site never do. */
export const PATH_PREFIX = "/_rweb/";

/** The path events requests go to. */
export const PAGE_PATH = "/_rweb/page";

/** The paths of the wasm shell's files start with this; the hash of the set and a file's name follow. */
export const SHELL_PREFIX = "/_rweb/shell/";

/** Whether `s` has the form of a page token (`docs/PROTOCOL.md`, section 4.10). */
export function isToken(s: string): boolean {
  return /^[A-Za-z0-9_-]{1,128}$/.test(s);
}

/** A page's three representations, in the order that breaks ties. */
export type Representation = "html" | "markdown" | "frame";

const MEDIA: Record<Representation, [string, string]> = {
  html: ["text", "html"],
  markdown: ["text", "markdown"],
  frame: ["application", "x-rweb-frame"],
};

/** The `Content-Type` of an answer in `r`. */
export function contentType(r: Representation): string {
  return r === "html" ? MEDIA_HTML : r === "markdown" ? MEDIA_MARKDOWN : MEDIA_FRAME;
}

/** `s` with ASCII capitals made small, and nothing else changed (header names and media types compare case-insensitively in ASCII only). */
function asciiLower(s: string): string {
  return s.replace(/[A-Z]/g, (c) => String.fromCharCode(c.charCodeAt(0) + 32));
}

/** Whether a `Content-Type` value names media type `media`, whatever its parameters. */
export function isMedia(value: string | undefined | null, media: string): boolean {
  return value !== undefined && value !== null && asciiLower(value.split(";", 1)[0]!.trim()) === media;
}

/** RFC 9110 `qvalue` in thousandths: `0`, `1`, or up to three decimals; `undefined` for anything else. */
function quality(text: string): number | undefined {
  const dot = text.indexOf(".");
  const int = dot < 0 ? text : text.slice(0, dot);
  const frac = dot < 0 ? "" : text.slice(dot + 1);
  if (frac.length > 3 || !/^[0-9]*$/.test(frac)) return undefined;
  const thousandths = Number(frac.padEnd(3, "0"));
  if (int === "0") return thousandths;
  if (int === "1" && thousandths === 0) return 1000;
  return undefined;
}

interface MediaRange {
  ty: string;
  sub: string;
  q: number;
  /** Its last `frames` parameter is `plain`. */
  plain: boolean;
  /** Its last `level` parameter, when that is a number. */
  level: number | undefined;
  /** Its last `scene` parameter, when that is a number. */
  scene: number | undefined;
}

/** The value of a parameter that is a number: one to nine decimal digits; anything else is as none. */
function count(value: string): number | undefined {
  return /^[0-9]{1,9}$/.test(value) ? Number(value) : undefined;
}

function mediaRange(text: string): MediaRange | undefined {
  const [first = "", ...params] = text.split(";");
  const slash = first.trim().indexOf("/");
  if (slash < 0) return undefined;
  const ty = first.trim().slice(0, slash).trim();
  const sub = first.trim().slice(slash + 1).trim();
  if (ty.length === 0 || sub.length === 0 || (ty === "*" && sub !== "*")) return undefined;
  let q = 1000;
  let plain = false;
  let level: number | undefined;
  let scene: number | undefined;
  for (const p of params) {
    const eq = p.indexOf("=");
    if (eq < 0) continue;
    const name = asciiLower(p.slice(0, eq).trim());
    const value = p.slice(eq + 1).trim();
    if (name === "q") {
      const v = quality(value);
      if (v === undefined) return undefined;
      q = v;
    } else if (name === "frames") plain = asciiLower(value) === "plain";
    else if (name === "level") level = count(value);
    else if (name === "scene") scene = count(value);
  }
  return { ty, sub, q, plain, level, scene };
}

/** How specifically `r` matches `ty/sub`: 2 exactly, 1 `type/*`, 0 `*\/*`. */
function specificity(r: MediaRange, ty: string, sub: string): number | undefined {
  if (r.ty === "*") return 0;
  if (asciiLower(r.ty) !== ty) return undefined;
  if (r.sub === "*") return 1;
  return asciiLower(r.sub) === sub ? 2 : undefined;
}

/** The range of `accept` that decides `rep`'s quality: the most specific one that matches it, and of equally specific ones the last. */
function deciding(accept: string, rep: Representation): { range: MediaRange; s: number } | undefined {
  const [ty, sub] = MEDIA[rep];
  let found: { range: MediaRange; s: number } | undefined;
  for (const text of accept.split(",")) {
    const range = mediaRange(text);
    if (range === undefined) continue;
    const s = specificity(range, ty, sub);
    if (s !== undefined && (found === undefined || s >= found.s)) found = { range, s };
  }
  return found;
}

/**
 * The representation an `Accept` header asks for (`docs/PROTOCOL.md`, section 1): each gets
 * the quality of the most specific range that matches it (of equally specific ones, the last);
 * the highest non-zero quality wins,
 * then the more specific match, then the earlier of HTML, Markdown, frame stream. No header is
 * HTML; `undefined` means none is acceptable (a `406`).
 */
export function negotiate(accept: string | undefined): Representation | undefined {
  if (accept === undefined) return "html";
  let best: { rep: Representation; q: number; s: number } | undefined;
  for (const rep of ["html", "markdown", "frame"] as const) {
    const found = deciding(accept, rep);
    if (found === undefined || found.range.q === 0) continue;
    const { s, range: { q } } = found;
    if (best === undefined || q > best.q || (q === best.q && s > best.s)) best = { rep, q, s };
  }
  return best?.rep;
}

/**
 * Whether the frame stream an `Accept` header asks for is one of plain frames (`docs/PROTOCOL.md`,
 * section 4.11): when the range that decides its quality names its type in full, with the
 * parameter `frames=plain`.
 */
export function plainFrames(accept: string | undefined): boolean {
  const found = accept === undefined ? undefined : deciding(accept, "frame");
  return found !== undefined && found.s === 2 && found.range.plain;
}

/**
 * The level of the view vocabulary (`docs/VIEW.md`, section 12) that an `Accept` header says its
 * client reads, if it says one: the number `6` of `application/x-rweb-frame;level=6`, read where
 * `plainFrames` reads `frames`. A client that says none does not read a page's content frames.
 */
export function askedLevel(accept: string | undefined): number | undefined {
  const found = accept === undefined ? undefined : deciding(accept, "frame");
  return found !== undefined && found.s === 2 ? found.range.level : undefined;
}

/**
 * The version of the written form of a scene (`docs/SCENE.md`) that an `Accept` header says its
 * client reads, if it says one: the number `1` of `application/x-rweb-frame;scene=1`, read where
 * `plainFrames` reads `frames`. A client that says none, or 0, reads no scene this package writes.
 */
export function askedScene(accept: string | undefined): number | undefined {
  const found = accept === undefined ? undefined : deciding(accept, "frame");
  return found !== undefined && found.s === 2 ? found.range.scene : undefined;
}

/** Whether the `Accept-Encoding` lines `values` take content coding `coding`: listed, or as `*`, with a quality that is not zero. */
export function takesCoding(values: readonly string[], coding: string): boolean {
  let named: boolean | undefined;
  let any: boolean | undefined;
  for (const item of values.flatMap((v) => v.split(","))) {
    const [name = "", ...params] = item.split(";").map((s) => asciiLower(s.trim()));
    const takes = !params.some((p) => /^q\s*=\s*0[0.]*$/.test(p));
    if (name === coding) named = takes;
    else if (name === "*") any = takes;
  }
  return named ?? any ?? false;
}

/** What a frame request asks for: the whole page, or its route header and first frame only. */
export type RequestMode = "full" | "frame";

/** The request mode an `X-Rweb-Mode` value says (absent is `full`); `undefined` for any other value. */
export function requestMode(value: string | undefined): RequestMode | undefined {
  const v = value?.trim();
  return v === undefined || v === "full" ? "full" : v === "frame" ? "frame" : undefined;
}

/** The capabilities a page may ask for, by bit (`docs/PROTOCOL.md`, section 9). */
export const CAPABILITIES = {
  OriginHttp: 0,
  OriginKvStore: 1,
  Navigator: 2,
  ClipboardRead: 3,
  ClipboardWrite: 4,
  FilePickerRead: 5,
  CrossOriginHttp: 6,
} as const;

/** A capability's name. */
export type Capability = keyof typeof CAPABILITIES;

/** The mask of every bit a capability has. */
export const CAPABILITY_BITS: number = Object.values(CAPABILITIES).reduce<number>((m, b) => m | (1 << b), 0);

/** The mask of `caps`. */
export function capabilityMask(caps: readonly Capability[]): number {
  return caps.reduce((m, c) => m | (1 << CAPABILITIES[c]), 0);
}
