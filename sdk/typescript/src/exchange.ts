// The events path (`docs/PROTOCOL.md`, section 11.2): the checks of a request that drives a
// page, in their order, before the page hears of it. A request that fails one changes nothing.

import type { Instances } from "./instances.js";
import { DEFAULT_PAGE_LIMITS, type PageLimits } from "./limits.js";
import { HEADER_LEAVE, HEADER_PAGE, HEADER_SEQ, isMedia, isToken, MEDIA_INPUT, MEDIA_OUTPUT } from "./protocol.js";
import { one, pageRequest, plain, type Answer, type SiteRequest } from "./request.js";

const refusal = (status: number, message: string) => plain(status, message, false);

/** The number of an events request: 1 to 4,294,967,295 in decimal, with no sign and no leading zero. */
export function sequenceNumber(value: string | undefined | null): number | undefined {
  if (value === undefined || value === null || !/^[1-9][0-9]{0,9}$/.test(value)) return undefined;
  const n = Number(value);
  return n <= 0xffff_ffff ? n : undefined;
}

const DEFAULT_PORTS: Readonly<Record<string, string>> = { "http:": "80", "https:": "443" };

/** Whether `origin` (an `Origin` header) names the host and port of `host` (the `Host` of the same request). A port neither writes is the default of the origin's scheme. */
export function sameHost(origin: string, host: string): boolean {
  const o = /^(https?:)\/\/([^/?#@\\]+)$/i.exec(origin);
  if (o === null) return false;
  const scheme = o[1]!.toLowerCase();
  const parts = (authority: string) => {
    const m = /^(\[[0-9a-f:.]+\]|[^:[\]@/\\?#\s]+)(?::([0-9]+))?$/i.exec(authority);
    return m === null ? undefined : `${m[1]!.toLowerCase()}:${m[2] ?? DEFAULT_PORTS[scheme]}`;
  };
  const a = parts(o[2]!);
  return a !== undefined && a === parts(host);
}

/** Answers `req`, a request on the events path, for the pages in `instances`. */
export async function answerEvents(req: SiteRequest, instances: Instances, bounds: PageLimits = DEFAULT_PAGE_LIMITS): Promise<Answer> {
  if (req.method !== "POST") {
    const a = refusal(405, "method not allowed");
    return { ...a, headers: [...a.headers, ["allow", "POST"]] };
  }
  const token = one(req, HEADER_PAGE);
  if (token === undefined || token === null || !isToken(token)) return refusal(403, "X-Rweb-Page must be one page token");
  const origin = one(req, "origin");
  const host = one(req, "host");
  if (typeof origin !== "string" || typeof host !== "string" || !sameHost(origin, host)) return refusal(403, "the request does not come from a page of this origin");
  const site = one(req, "sec-fetch-site");
  if (site !== undefined && site !== "same-origin") return refusal(403, "the request does not come from a page of this origin");

  const leave = one(req, HEADER_LEAVE);
  if (leave !== undefined) {
    if (leave !== "1") return refusal(400, "X-Rweb-Leave must be 1");
    const page = instances.find(token);
    if (page === undefined) return refusal(410, "there is no such page");
    if (page.host !== hostKey(host)) return refusal(403, "the page is another host's");
    instances.leave(token);
    return { status: 204, headers: [], body: new Uint8Array() };
  }

  const number = sequenceNumber(one(req, HEADER_SEQ));
  if (number === undefined) return refusal(400, "X-Rweb-Seq must be one number from 1 to 4294967295");
  if (!isMedia(one(req, "content-type"), MEDIA_INPUT)) return refusal(415, `Content-Type must be ${MEDIA_INPUT}`);
  const body = (await req.body?.(bounds.maxBodyBytes)) ?? new Uint8Array();
  if (body === "cut") return refusal(400, "the body did not arrive whole");
  // From here to the answer nothing waits: the page found is the page that gets the request.
  const page = instances.find(token);
  if (page === undefined) return refusal(410, "there is no such page");
  if (page.host !== hostKey(host)) return refusal(403, "the page is another host's");
  const result = instances.input(token, { number, body, request: pageRequest(req) });
  if (result === undefined) return refusal(410, "there is no such page");
  if (result.is === "older") return refusal(409, "a later request was applied");
  const headers: [string, string][] = [
    ["content-type", MEDIA_OUTPUT],
    ["cache-control", "no-store"],
  ];
  if (result.is === "ended") return { status: 200, headers, body: result.record };
  const { answer } = result;
  return { status: 200, headers, body: new Uint8Array(), stream: answer, undelivered: () => answer.drop() };
}

/** A `Host` as an instance keeps it: hosts compare without case. */
export function hostKey(host: string): string {
  return host.toLowerCase();
}
