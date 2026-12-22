// A site served by Node's own `http` module: no framework, nothing but the request line and
// headers read, each answer written whole.

import * as http from "node:http";
import type { AddressInfo } from "node:net";
import type { Site, SiteRequest } from "./site.js";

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

/** `req` as the site reads it. */
export function siteRequest(req: http.IncomingMessage): SiteRequest {
  const headers = new Map<string, readonly string[]>();
  for (const [name, values] of Object.entries(req.headersDistinct)) {
    if (values !== undefined) headers.set(name.toLowerCase(), values);
  }
  return { method: req.method ?? "GET", path: targetPath(req.url ?? "/"), headers };
}

/** A request listener that answers with `site`. */
export function listener(site: Site): http.RequestListener {
  return (req, res) => {
    // Nothing of a request's body is read.
    req.resume();
    let answer;
    try {
      answer = site.answer(siteRequest(req));
    } catch (err) {
      console.error(`cannot answer ${req.method} ${req.url}: ${err instanceof Error ? err.message : String(err)}`);
      res.writeHead(500, { "content-type": "text/plain; charset=utf-8" });
      res.end("the server could not answer this request\n");
      return;
    }
    const headers: [string, string][] = answer.headers.map(([k, v]) => [k, v]);
    if (req.method !== "HEAD") headers.push(["content-length", String(answer.body.length)]);
    res.writeHead(answer.status, headers.flat());
    res.end(req.method === "HEAD" ? undefined : answer.body);
  };
}

/** Serves `site` on `port` (0 for any free one) at `host`; resolves with the server once it listens, and the address it is bound to. */
export function serve(site: Site, port = 0, host = "127.0.0.1"): Promise<{ server: http.Server; address: AddressInfo }> {
  const server = http.createServer(listener(site));
  return new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(port, host, () => {
      server.off("error", reject);
      resolve({ server, address: server.address() as AddressInfo });
    });
  });
}
