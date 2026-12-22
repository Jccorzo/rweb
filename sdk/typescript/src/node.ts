// A site served by Node's own `http` module: no framework. The body of a request is read only
// when it drives a page, and never more of it than the site's bound; an answer is written whole,
// but one that comes in parts as they come.

import * as http from "node:http";
import type { AddressInfo } from "node:net";
import type { BodyStream, ReadBody, SiteRequest } from "./request.js";
import type { Site } from "./site.js";
import { concat } from "./wire.js";

/** The path of a request target: an origin-form target up to its query; an absolute-form one's path (`/` when it has none); anything else as it is. */
export function targetPath(target: string): string {
  let t = target;
  const scheme = /^[A-Za-z][A-Za-z0-9+.-]*:\/\/[^/?#]*/.exec(t);
  if (scheme !== null) {
    t = t.slice(scheme[0].length);
    if (!t.startsWith("/")) t = `/${t}`;
  }
  const q = t.search(/[?#]/);
  return q < 0 ? t : t.slice(0, q);
}

/** The body of `req`: its bytes, at most `limit` of them; of a longer one nothing is kept, and what still comes is thrown away. */
export function readBody(req: http.IncomingMessage, limit: number): Promise<ReadBody> {
  return new Promise((resolve) => {
    const parts: Uint8Array[] = [];
    let size = 0;
    const done = (body: ReadBody) => {
      req.off("data", data).off("end", end).off("error", cut).off("close", cut);
      // Whatever comes yet: an error after this is nobody's.
      req.on("error", () => {}).resume();
      resolve(body);
    };
    const data = (part: Buffer) => {
      size += part.length;
      if (size > limit) done("too_large");
      else parts.push(new Uint8Array(part.buffer, part.byteOffset, part.length));
    };
    const end = () => done(concat(parts));
    const cut = () => done("cut");
    if (Number(req.headers["content-length"] ?? 0) > limit) {
      done("too_large");
      return;
    }
    req.on("data", data).on("end", end).on("error", cut).on("close", cut);
  });
}

/** `req` as the site reads it. */
export function siteRequest(req: http.IncomingMessage): SiteRequest {
  const headers = new Map<string, readonly string[]>();
  for (const [name, values] of Object.entries(req.headersDistinct)) {
    if (values !== undefined) headers.set(name.toLowerCase(), values);
  }
  return { method: req.method ?? "GET", path: targetPath(req.url ?? "/"), headers, body: (limit) => readBody(req, limit) };
}

/** Sends `body` part by part, no faster than the client reads. */
async function send(res: http.ServerResponse, body: BodyStream): Promise<void> {
  const cutOff = () => res.destroy();
  body.dropped.addEventListener("abort", cutOff, { once: true });
  try {
    for (let part = await body.next(); part !== undefined; part = await body.next()) {
      if (res.write(part) || res.destroyed) continue;
      await new Promise<void>((resolve) => {
        const go = () => {
          res.off("drain", go).off("close", go);
          resolve();
        };
        res.on("drain", go).on("close", go);
      });
    }
    // What was given up is cut short, so that its client cannot take it for whole.
    if (body.dropped.aborted) res.destroy();
    else res.end();
  } finally {
    body.dropped.removeEventListener("abort", cutOff);
  }
}

async function respond(site: Site, req: http.IncomingMessage, res: http.ServerResponse): Promise<void> {
  let closed = false;
  res.once("close", () => {
    closed = true;
  });
  // A connection that fails is told by `close`.
  res.on("error", () => {});
  const answer = await site.answer(siteRequest(req));
  // Nothing more of the request is read.
  req.resume();
  const { undelivered } = answer;
  if (undelivered !== undefined) {
    const gone = () => {
      if (!res.writableFinished) undelivered();
    };
    if (closed) gone();
    else res.once("close", gone);
  }
  const headers: [string, string][] = answer.headers.map(([k, v]) => [k, v]);
  if (answer.stream !== undefined) {
    res.writeHead(answer.status, headers.flat());
    // The client sees that its request was taken before the page has anything to say.
    res.flushHeaders();
    await send(res, answer.stream);
    return;
  }
  if (req.method !== "HEAD" && answer.status !== 204 && answer.status !== 304) headers.push(["content-length", String(answer.body.length)]);
  res.writeHead(answer.status, headers.flat());
  res.end(req.method === "HEAD" ? undefined : answer.body);
}

/** A request listener that answers with `site`. */
export function listener(site: Site): http.RequestListener {
  return (req, res) => {
    respond(site, req, res).catch((err: unknown) => {
      console.error(`cannot answer ${req.method} ${req.url}: ${err instanceof Error ? err.message : String(err)}`);
      if (res.headersSent) {
        res.destroy();
        return;
      }
      res.writeHead(500, { "content-type": "text/plain; charset=utf-8" });
      res.end("the server could not answer this request\n");
    });
  };
}

/** How long a connection may stay silent, in milliseconds: longer than any answer to an events request is open. */
const SILENCE = 120_000;

/** Serves `site` on `port` (0 for any free one) at `host`; resolves with the server once it listens, and the address it is bound to. */
export function serve(site: Site, port = 0, host = "127.0.0.1"): Promise<{ server: http.Server; address: AddressInfo }> {
  const server = http.createServer(listener(site));
  server.timeout = SILENCE;
  return new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(port, host, () => {
      server.off("error", reject);
      resolve({ server, address: server.address() as AddressInfo });
    });
  });
}
