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
/** The `X-Rweb-Purpose` value of a fetch ahead of a navigation. */
export const PURPOSE_AHEAD = "ahead";

/** The `Vary` value of every page answer. */
export const VARY_PAGE = "Accept, X-Rweb-Mode, X-Rweb-Purpose, X-Rweb-Guests";

/** Every path the protocol itself serves starts with this; routes of a site never do. */
export const PATH_PREFIX = "/_rweb/";

/** The path events requests go to. */
export const PAGE_PATH = "/_rweb/page";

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
}

function mediaRange(text: string): MediaRange | undefined {
  const [first = "", ...params] = text.split(";");
  const slash = first.trim().indexOf("/");
  if (slash < 0) return undefined;
  const ty = first.trim().slice(0, slash).trim();
  const sub = first.trim().slice(slash + 1).trim();
  if (ty.length === 0 || sub.length === 0 || (ty === "*" && sub !== "*")) return undefined;
  let q = 1000;
  for (const p of params) {
    const eq = p.indexOf("=");
    if (eq < 0) continue;
    if (asciiLower(p.slice(0, eq).trim()) === "q") {
      const v = quality(p.slice(eq + 1).trim());
      if (v === undefined) return undefined;
      q = v;
    }
  }
  return { ty, sub, q };
}

/** How specifically `r` matches `ty/sub`: 2 exactly, 1 `type/*`, 0 `*\/*`. */
function specificity(r: MediaRange, ty: string, sub: string): number | undefined {
  if (r.ty === "*") return 0;
  if (asciiLower(r.ty) !== ty) return undefined;
  if (r.sub === "*") return 1;
  return asciiLower(r.sub) === sub ? 2 : undefined;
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
  const ranges = accept.split(",").map(mediaRange).filter((r) => r !== undefined);
  let best: { rep: Representation; q: number; s: number } | undefined;
  for (const rep of ["html", "markdown", "frame"] as const) {
    const [ty, sub] = MEDIA[rep];
    let score: { q: number; s: number } | undefined;
    for (const r of ranges) {
      const s = specificity(r, ty, sub);
      // The most specific range decides; between equally specific ones, the last.
      if (s !== undefined && (score === undefined || s >= score.s)) score = { q: r.q, s };
    }
    if (score === undefined || score.q === 0) continue;
    if (best === undefined || score.q > best.q || (score.q === best.q && score.s > best.s)) best = { rep, ...score };
  }
  return best?.rep;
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
