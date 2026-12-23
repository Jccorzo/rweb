// Live pages over Node's own `http`, on a loopback port the system picks: an answer that comes
// in parts, a client that goes away, bodies that are too large or stop short, and requests no
// client would send, after which the server serves on.

import assert from "node:assert/strict";
import * as http from "node:http";
import * as net from "node:net";
import { test } from "node:test";

import { box, button, text } from "../src/elements.js";
import { ManualClock } from "../src/clock.js";
import { DEFAULT_PAGE_LIMITS } from "../src/limits.js";
import { livePage } from "../src/live.js";
import { serve } from "../src/node.js";
import { Site } from "../src/site.js";
import { concat } from "../src/wire.js";
import { Client, event, events, type Send } from "./client.js";

interface Running {
  readonly site: Site;
  readonly clock: ManualClock;
  readonly port: number;
  readonly host: string;
  /** Handlers that wait for the test, and the signals they got. */
  readonly held: { release: () => void; signal: AbortSignal }[];
  /** What loads of `/slow` wait for. */
  readonly loads: (() => void)[];
  /** Changes what `/watching` follows. */
  set(value: number): void;
  /** Resolves when the server knows that the next of its answers is over, sent or not. */
  closed(): Promise<void>;
  /** Resolves when the server knows that the next of its connections is gone. */
  disconnected(): Promise<void>;
  client(): Client;
}

/** Runs `f` against a server of its own, stopped whatever comes of it. */
async function running(f: (r: Running) => Promise<void>): Promise<void> {
  const held: Running["held"] = [];
  const loads: (() => void)[] = [];
  const page = livePage({
    route: "/",
    start: () => 0,
    render: (n: number) => box({}, text(String(n), { key: "n" }), button({ key: "add", clickable: true }, text("Add")), button({ key: "hold", clickable: true }, text("Hold"))),
    on: {
      click: {
        add: (n) => n + 1,
        hold: (n, _, ctx) => {
          ctx.show(n + 10);
          return new Promise((resolve) => {
            held.push({ release: () => resolve(n + 100), signal: ctx.signal });
          });
        },
      },
    },
  });
  const clock = new ManualClock();
  const slow = livePage({ ...page, route: "/slow", start: () => new Promise<number>((resolve) => loads.push(() => resolve(0))) });
  let value = 0;
  const followers = new Set<() => void>();
  const watching = livePage({
    ...page,
    route: "/watching",
    watch: {
      start: ({ wake }) => {
        followers.add(wake);
        return () => followers.delete(wake);
      },
      changed: () => value,
    },
  });
  const set = (to: number) => {
    value = to;
    for (const wake of followers) wake();
  };
  const site = new Site([page, slow, watching], { zstd: "raw", clock, log: () => {}, pageLimits: { maxBodyBytes: 4096 } });
  const { server, address } = await serve(site);
  const host = `127.0.0.1:${address.port}`;
  const waiting: (() => void)[] = [];
  server.on("request", (_, res) => res.once("close", () => waiting.shift()?.()));
  const left: (() => void)[] = [];
  server.on("connection", (socket) => socket.once("close", () => left.shift()?.()));
  try {
    await f({ site, clock, port: address.port, host, held, loads, set, closed: () => new Promise((resolve) => waiting.push(resolve)), disconnected: () => new Promise((resolve) => left.push(resolve)), client: () => new Client(over(address.port), { host, origin: `http://${host}` }) });
  } finally {
    site.close();
    server.closeAllConnections();
    await new Promise((resolve) => server.close(resolve));
  }
}

/** Sends over a connection of its own. */
function over(port: number): Send {
  return ({ method, path, headers, body }) =>
    new Promise((resolve, reject) => {
      const req = http.request({ host: "127.0.0.1", port, method, path, headers: { ...headers, "content-length": body?.length ?? 0 }, agent: false }, (res) => {
        const parts: Uint8Array[] = [];
        res.on("data", (d: Buffer) => parts.push(new Uint8Array(d)));
        res.on("error", reject);
        res.on("end", () => resolve({ status: res.statusCode!, headers: res.headers as Record<string, string>, body: concat(parts) }));
      });
      req.on("error", reject);
      req.end(body);
    });
}

/** Sends an events request and gives its answer as it comes. */
function streamed(r: Running, c: Client, seq: number, body: Uint8Array): Promise<{ req: http.ClientRequest; res: http.IncomingMessage }> {
  return new Promise((resolve, reject) => {
    const { method, path, headers } = c.request(seq);
    const req = http.request({ host: "127.0.0.1", port: r.port, method, path, headers: { ...headers, "content-length": body.length }, agent: false }, (res) => resolve({ req, res }));
    req.on("error", reject);
    req.end(body);
  });
}

/** Sends `bytes` as they are, and gives all that comes back until the server closes, or `until` is in it. */
function raw(port: number, bytes: string | Uint8Array, until?: string): Promise<string> {
  return new Promise((resolve, reject) => {
    const socket = net.connect(port, "127.0.0.1", () => socket.write(bytes));
    let all = "";
    const done = () => {
      socket.destroy();
      resolve(all);
    };
    socket.setEncoding("latin1");
    socket.on("data", (d: string) => {
      all += d;
      if (until !== undefined && all.includes(until)) done();
    });
    socket.on("end", done);
    // A server that hangs up on what it cannot read may do so before it has read all of it.
    socket.on("error", (e: NodeJS.ErrnoException) => (e.code === "ECONNRESET" || e.code === "EPIPE" ? done() : reject(e)));
  });
}

test("a page is loaded, clicked and left over HTTP", () =>
  running(async (r) => {
    const c = await r.client().load("/");
    assert.equal(await c.click("add"), "quiet");
    assert.equal(await c.click("add"), "quiet");
    assert.equal(c.text("n"), "2");
    const { "x-rweb-seq": _, ...headers } = c.eventHeaders(3, { "x-rweb-leave": "1" });
    const gone = await c.send({ method: "POST", path: "/_rweb/page", headers });
    assert.equal(gone.status, 204);
    assert.equal((await c.send(c.request(3))).status, 410);
  }));

test("an output comes down while its handler works on", () =>
  running(async (r) => {
    const c = await r.client().load("/");
    const { res } = await streamed(r, c, 1, events(event.click(c.id("hold"))));
    const parts: Uint8Array[] = [];
    const first = await new Promise<Buffer>((resolve) => res.once("data", resolve));
    parts.push(new Uint8Array(first));
    assert.equal(r.held.length, 1, "the handler still works");
    r.held[0]!.release();
    for await (const d of res) parts.push(new Uint8Array(d as Buffer));
    c.seq = 1;
    assert.equal(c.take(concat(parts)), "quiet");
    assert.deepEqual([c.text("n"), c.batches], ["100", ["patch", "patch"]]);
  }));

test("a client that goes away in the middle of an answer gets the page whole with its next request", () =>
  running(async (r) => {
    const c = await r.client().load("/");
    const { req, res } = await streamed(r, c, 1, events(event.click(c.id("hold"))));
    res.on("error", () => {});
    const closed = r.closed();
    req.destroy();
    await closed;
    // The handler was not stopped by that: the page lives on.
    assert.equal(r.held[0]!.signal.aborted, false);
    r.held[0]!.release();
    c.seq = 1;
    assert.equal(await c.post(), "quiet");
    assert.deepEqual([c.text("n"), c.batches], ["100", ["snapshot"]]);
  }));

test("a retry while the first answer is still open takes over from it", () =>
  running(async (r) => {
    const c = await r.client().load("/");
    const body = events(event.click(c.id("hold")));
    const { res } = await streamed(r, c, 1, body);
    const cut = new Promise<void>((resolve) => res.once("close", resolve));
    res.on("error", () => {}).resume();
    const again = c.send(c.request(1, body));
    // The first is cut short, so its client cannot take it for a whole answer.
    await cut;
    assert.equal(res.complete, false);
    r.held[0]!.release();
    assert.equal(c.take((await again).body), "quiet");
    assert.equal(r.held.length, 1, "it was applied once");
    assert.equal(c.text("n"), "100");
  }));

test("a held request is answered when the page changes, and one that is overtaken leaves its connection for the next", () =>
  running(async (r) => {
    const c = await r.client().load("/watching");
    assert.equal(await c.post(), "quiet");
    assert.ok(c.watching);
    const socket = net.connect(r.port, "127.0.0.1");
    socket.setEncoding("latin1");
    let all = "";
    let came = () => {};
    socket.on("data", (d: string) => {
      all += d;
      came();
    });
    /** What came since the last call, once it ends with `text`. */
    const until = async (text: string) => {
      while (!all.endsWith(text)) await new Promise<void>((resolve) => (came = resolve));
      const seen = all;
      all = "";
      return seen;
    };
    const hold = () => {
      const { method, path, headers } = c.holdRequest();
      const lines = Object.entries(headers).map(([k, v]) => `${k}: ${v}\r\n`);
      socket.write(`${method} ${path} HTTP/1.1\r\n${lines.join("")}content-length: 0\r\n\r\n`);
    };
    const LAST_CHUNK = "0\r\n\r\n";
    hold();
    // The head comes before there is anything to say.
    assert.match(await until("\r\n\r\n"), /^HTTP\/1\.1 200 OK\r\n[^]*application\/x-rweb-output/);
    // An event, over another connection: the held answer is over, and says nothing.
    assert.equal(await c.click("add"), "quiet");
    assert.equal(await until(LAST_CHUNK), LAST_CHUNK);
    hold();
    await until("\r\n\r\n");
    r.clock.advance(1000);
    r.set(7);
    const answer = await until(LAST_CHUNK);
    assert.ok(answer.includes("7"), "the page's patch");
    c.taken += 1;
    // A site that is closed keeps nobody waiting.
    hold();
    await until("\r\n\r\n");
    r.site.close();
    await until(LAST_CHUNK);
    socket.destroy();
  }));

test("a body over the bound ends the page, said in its length or found out", () =>
  running(async (r) => {
    for (const chunked of [false, true]) {
      const c = await r.client().load("/");
      const body = new Uint8Array(5000);
      const headers = { ...c.eventHeaders(1), ...(chunked ? { "transfer-encoding": "chunked" } : { "content-length": body.length }) };
      const a = await new Promise<{ status: number; body: Uint8Array }>((resolve, reject) => {
        const req = http.request({ host: "127.0.0.1", port: r.port, method: "POST", path: "/_rweb/page", headers, agent: false }, async (res) => {
          const parts: Uint8Array[] = [];
          for await (const d of res) parts.push(new Uint8Array(d as Buffer));
          resolve({ status: res.statusCode!, body: concat(parts) });
        });
        req.on("error", reject);
        req.end(body);
      });
      assert.equal(a.status, 200);
      assert.deepEqual(c.take(a.body), { why: 2, message: "the request is over the limit of 4096 bytes" });
      assert.equal((await c.send(c.request(2))).status, 410);
    }
  }));

test("requests no client sends do not stop the server", () =>
  running(async (r) => {
    const c = await r.client().load("/");
    const head = (more: string[]) => ["POST /_rweb/page HTTP/1.1", `Host: ${r.host}`, `Origin: http://${r.host}`, "Content-Type: application/x-rweb-input", `X-Rweb-Page: ${c.token}`, ...more, "", ""].join("\r\n");
    // The body stops before its end.
    const cut = net.connect(r.port, "127.0.0.1", () => {
      cut.end(`${head(["X-Rweb-Seq: 1", "Content-Length: 100"])}short`);
    });
    cut.on("error", () => {});
    await new Promise((resolve) => cut.on("close", resolve).resume());
    for (const bytes of ["\0\0\0\0\r\n\r\n", "POST /_rweb/page HTTP/1.1\r\n\r\n", `${head(["X-Rweb-Seq: 1", "Transfer-Encoding: chunked"])}zz\r\n`, head(["X-Rweb-Seq: 1", "Content-Length: -5"]), `${head([`X-Rweb-Seq: ${"9".repeat(20_000)}`])}`]) {
      assert.doesNotMatch(await raw(r.port, bytes, "\r\n\r\n"), /^HTTP\/1.1 (200|5)/);
    }
    assert.match(await raw(r.port, "POST http://x.test/_rweb/page?x=1 HTTP/1.1\r\nHost: a\r\nHost: b\r\nConnection: close\r\n\r\n"), /^HTTP\/1.1 4/);
    // None of them was a request of the page's.
    assert.equal(await c.click("add"), "quiet");
    assert.equal(c.text("n"), "1");
  }));

test("a page whose load did not reach its client is not kept", () =>
  running(async (r) => {
    // The client is gone before the page is made.
    const closed = r.closed();
    const socket = net.connect(r.port, "127.0.0.1", () => socket.write(`GET /slow HTTP/1.1\r\nHost: ${r.host}\r\nAccept: application/x-rweb-frame\r\n\r\n`));
    socket.on("error", () => {});
    while (r.loads.length === 0) await new Promise((resolve) => setImmediate(resolve));
    socket.destroy();
    await closed;
    r.loads[0]!();
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(r.site.openPages, 0);
  }));

test("a page whose load was written and never read lives until it expires", () =>
  running(async (r) => {
    // The answer is with the operating system, whole: no write failed, and that is all the server
    // is told.
    const over = r.closed();
    const socket = net.connect(r.port, "127.0.0.1", () => socket.pause().write(`GET / HTTP/1.1\r\nHost: ${r.host}\r\nAccept: application/x-rweb-frame\r\n\r\n`));
    socket.on("error", () => {});
    await over;
    assert.equal(r.site.openPages, 1);
    const gone = r.disconnected();
    socket.destroy();
    await gone;
    assert.equal(r.site.openPages, 1);
    r.clock.advance(DEFAULT_PAGE_LIMITS.idleExpiry + DEFAULT_PAGE_LIMITS.sweepEvery);
    assert.equal(r.site.openPages, 0);
  }));
