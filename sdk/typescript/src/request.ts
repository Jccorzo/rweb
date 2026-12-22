// A request and its answer as a site sees them, without HTTP plumbing: what `node.ts` makes of
// Node's, and what a test makes by hand.

import type { PageRequest } from "./live.js";
import { HEADER_PAGE, MEDIA_TEXT, VARY_PAGE } from "./protocol.js";

/** The body of a request, read up to a bound: its bytes, that it was larger, or that it stopped before its end. */
export type ReadBody = Uint8Array | "too_large" | "cut";

/** A request, as the site needs it. */
export interface SiteRequest {
  readonly method: string;
  /** The request target's path, without its query. */
  readonly path: string;
  /** Header values by lowercase name, each repeat its own entry. */
  readonly headers: ReadonlyMap<string, readonly string[]>;
  /** Reads the body, keeping no more than `limit` bytes. Called at most once, and only for an events request; without it the body is empty. */
  readonly body?: (limit: number) => Promise<ReadBody>;
}

/** A body that is made while it is sent. */
export interface BodyStream {
  /** The next part, when there is one; `undefined` after the last. */
  next(): Promise<Uint8Array | undefined>;
  /** Aborted when nothing more of it should be sent, not even what was handed over: its client gave it up. */
  readonly dropped: AbortSignal;
}

/** An answer: status, headers in order, and the body (empty for `HEAD`). */
export interface Answer {
  readonly status: number;
  readonly headers: readonly (readonly [string, string])[];
  readonly body: Uint8Array;
  /** The body, in place of `body`, when it comes in parts. */
  readonly stream?: BodyStream;
  /** To be called when the connection failed before all of the answer was sent. */
  readonly undelivered?: () => void;
}

const encoder = new TextEncoder();

/** A header value is text when every byte is visible ASCII, a space or a tab. */
export function isText(v: string): boolean {
  for (let i = 0; i < v.length; i++) {
    const c = v.charCodeAt(i);
    if (c !== 0x09 && (c < 0x20 || c > 0x7e)) return false;
  }
  return true;
}

/** One header's value: `undefined` when absent, `null` when repeated or not text. */
export function one(req: SiteRequest, name: string): string | undefined | null {
  const values = req.headers.get(name) ?? [];
  if (values.length === 0) return undefined;
  if (values.length > 1 || !isText(values[0]!)) return null;
  return values[0]!;
}

/** A short plain-text answer. */
export function plain(status: number, message: string, vary: boolean): Answer {
  const headers: [string, string][] = [["content-type", MEDIA_TEXT]];
  if (vary) headers.push(["vary", VARY_PAGE]);
  return { status, headers, body: encoder.encode(`${message}\n`) };
}

/** Who sent `req`, for a page's code. The token is the exchange's, so it is not shown. */
export function pageRequest(req: SiteRequest): PageRequest {
  const { headers } = req;
  return {
    header: (name) => {
      const n = name.toLowerCase();
      const values = n === HEADER_PAGE ? undefined : headers.get(n);
      return values?.join(n === "cookie" ? "; " : ", ");
    },
    cookie: (name) => {
      for (const pair of (headers.get("cookie") ?? []).flatMap((v) => v.split(";"))) {
        const eq = pair.indexOf("=");
        if (eq >= 0 && pair.slice(0, eq).trim() === name) return pair.slice(eq + 1).trim();
      }
      return undefined;
    },
  };
}
