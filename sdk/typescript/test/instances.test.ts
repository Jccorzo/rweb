// The table of open pages: each move of an instance's life, its bounds, and its one clock. No
// test waits for time: the clock is the test's.

import assert from "node:assert/strict";
import { test } from "node:test";
import { inspect } from "node:util";

import { box, button, text } from "../src/elements.js";
import { ManualClock } from "../src/clock.js";
import { Instances, meaning, type InputResult, type PageAnswer } from "../src/instances.js";
import { DEFAULT_PAGE_LIMITS, type PageLimits } from "../src/limits.js";
import { livePage, PageRun, type HandlerContext, type PageRequest } from "../src/live.js";
import { concat } from "../src/wire.js";
import { decodeAnswer, event, events, type End } from "./client.js";

const NOBODY: PageRequest = { header: () => undefined, cookie: () => undefined };
const CONTEXT = { path: "/", route: "/", raw: () => "", param: () => "" };

/** A page that counts clicks on its button (node 3), and whose other button (node 5) holds until told. */
class Counter {
  readonly held: { release: () => void }[] = [];
  readonly signals: AbortSignal[] = [];
  readonly run: PageRun<number>;

  constructor(limits?: PageLimits) {
    const page = livePage({
      route: "/",
      start: () => 0,
      render: (n: number) => box({}, text(String(n)), button({ key: "add", clickable: true }, text("Add")), button({ key: "hold", clickable: true }, text("Hold"))),
      on: {
        click: {
          add: (n) => n + 1,
          hold: (n, _, ctx: HandlerContext<number>) => {
            this.signals.push(ctx.signal);
            return new Promise((resolve) => this.held.push({ release: () => resolve(n + 100) }));
          },
        },
      },
    });
    this.run = new PageRun(page, CONTEXT, 0, limits === undefined ? {} : { pageLimits: limits });
    this.run.first();
  }
}

const ADD = events(event.click(3));
const HOLD = events(event.click(5));

function table(bounds: Partial<PageLimits> = {}) {
  const clock = new ManualClock();
  const pageLimits = { ...DEFAULT_PAGE_LIMITS, ...bounds };
  const instances = new Instances({ clock, pageLimits });
  const open = () => {
    const page = new Counter(pageLimits);
    const token = instances.add(page.run, "a.test");
    assert.ok(token !== undefined);
    return { token, page };
  };
  const send = (token: string, number: number, body: Uint8Array | "too_large" = new Uint8Array()) => instances.input(token, { number, body, request: NOBODY });
  return { clock, instances, open, send, pageLimits };
}

function answerOf(r: InputResult | undefined): PageAnswer {
  assert.ok(r?.is === "answer", `${r?.is}`);
  return r.answer;
}

async function read(a: PageAnswer) {
  const parts: Uint8Array[] = [];
  for (let p = await a.next(); p !== undefined; p = await a.next()) parts.push(p);
  return decodeAnswer(concat(parts));
}

/** The answer's batches and how it ended. */
async function summary(r: InputResult | undefined): Promise<{ batches: (string | undefined)[]; end: End }> {
  const { outputs, end } = await read(answerOf(r));
  return { batches: outputs.map((o) => o.batch?.kind), end };
}

test("what a number means", () => {
  assert.equal(meaning(0, 1), "next");
  assert.equal(meaning(0, 2), "ahead");
  assert.equal(meaning(4, 5), "next");
  assert.equal(meaning(4, 4), "again");
  assert.equal(meaning(4, 3), "older");
  assert.equal(meaning(4, 6), "ahead");
});

test("a number is applied once: the next one, again, an older one, one ahead", async () => {
  const t = table();
  const { token } = t.open();
  assert.deepEqual(await summary(t.send(token, 1, ADD)), { batches: ["patch"], end: "quiet" });
  assert.deepEqual(await summary(t.send(token, 1, ADD)), { batches: ["snapshot"], end: "quiet" });
  assert.deepEqual(await summary(t.send(token, 2, ADD)), { batches: ["patch"], end: "quiet" });
  assert.deepEqual(t.send(token, 1, ADD), { is: "older" });
  assert.equal(t.instances.find(token)?.applied, 2);
  const ahead = t.send(token, 4, ADD);
  assert.ok(ahead?.is === "ended");
  assert.deepEqual(decodeAnswer(ahead.record).end, { why: 2, message: "request 4 came after request 2" });
  assert.equal(t.instances.find(token), undefined);
  assert.equal(t.send(token, 3, ADD), undefined);
});

test("a request that breaks the exchange ends the instance, whatever it was doing", async () => {
  for (const [body, message] of [
    ["too_large", /over the limit of 1048640 bytes/],
    [Uint8Array.of(2, 0), /start_record/],
    [Uint8Array.of(4, 9), /length_past_end/],
    [events(event.click(0)), /zero_id/],
  ] as const) {
    const t = table();
    const { token, page } = t.open();
    // An answer is open, and its handler works.
    const open = answerOf(t.send(token, 1, HOLD));
    const waiting = open.next();
    const r = t.send(token, 2, body);
    assert.ok(r?.is === "ended");
    const { outputs, end } = decodeAnswer(r.record);
    assert.deepEqual(outputs, []);
    assert.ok(typeof end === "object" && end.why === 2 && message.test(end.message), JSON.stringify(end));
    assert.equal(t.instances.size, 0);
    // The answer it had open says nothing more, and its handler is told.
    assert.equal(await waiting, undefined);
    assert.ok(open.dropped.aborted && page.signals[0]!.aborted);
  }
});

test("an idle page expires by the clock, when it is asked for and when it is swept", async () => {
  const t = table({ idleExpiry: 1000, sweepEvery: 10_000 });
  const a = t.open().token;
  const b = t.open().token;
  t.clock.advance(999);
  // Asking whether it is there is not using it.
  assert.ok(t.instances.find(a) !== undefined);
  await read(answerOf(t.send(b, 1, ADD)));
  t.clock.advance(1);
  assert.equal(t.send(a, 1, ADD), undefined);
  assert.equal(t.instances.size, 1);
  t.clock.advance(998);
  assert.ok(t.instances.find(b) !== undefined);
  // Nobody asks: the sweep ends it.
  t.clock.advance(1);
  assert.equal(t.instances.size, 1);
  t.clock.advance(8_001);
  assert.equal(t.instances.size, 0);
  // The sweep starts again with the next page.
  const c = t.open().token;
  t.clock.advance(20_000);
  assert.equal(t.instances.size, 0);
  assert.equal(t.instances.find(c), undefined);
});

test("a page with an answer open does not expire, however long its time was over", async () => {
  const t = table({ idleExpiry: 1000, sweepEvery: 100, answerBound: 5000 });
  const { token, page } = t.open();
  const answer = answerOf(t.send(token, 1, HOLD));
  const done = read(answer);
  t.clock.advance(4999);
  assert.equal(t.instances.find(token)?.phase.is, "handling");
  t.clock.advance(1);
  assert.equal((await done).end, "busy");
  // Idle from when the answer was over.
  assert.deepEqual(t.instances.find(token)?.phase, { is: "idle", since: 5000 });
  page.held[0]!.release();
  t.clock.advance(999);
  assert.deepEqual(await summary(t.send(token, 2)), { batches: ["patch"], end: "quiet" });
});

test("a full table lets the page idle for the longest go, and refuses when none is idle", async () => {
  const t = table({ maxInstances: 2 });
  const a = t.open().token;
  t.clock.advance(1);
  const b = t.open().token;
  t.clock.advance(1);
  await read(answerOf(t.send(a, 1, ADD)));
  // `b` is idle for longer now.
  const c = t.open().token;
  assert.equal(t.instances.find(b), undefined);
  assert.equal(t.instances.size, 2);
  // Both have an answer open: nobody gives way.
  const open = [a, c].map((token, i) => answerOf(t.send(token, i === 0 ? 2 : 1, HOLD)));
  assert.equal(t.instances.add(new Counter().run, "a.test"), undefined);
  assert.equal(t.instances.size, 2);
  open[1]!.drop();
  assert.ok(t.instances.add(new Counter().run, "a.test") !== undefined);
  assert.equal(t.instances.find(c), undefined);
});

test("an answer given up is made up for: the next gives the page whole", async () => {
  const t = table();
  const { token, page } = t.open();
  // The client's connection failed while the page worked.
  const first = answerOf(t.send(token, 1, HOLD));
  const waiting = first.next();
  first.drop();
  assert.equal(await waiting, undefined);
  assert.equal(t.instances.find(token)?.phase.is, "idle");
  page.held[0]!.release();
  assert.deepEqual(await summary(t.send(token, 2)), { batches: ["snapshot"], end: "quiet" });
  // The client sent the next request without reading the answer to its last.
  const third = answerOf(t.send(token, 3, HOLD));
  const next = t.send(token, 4, ADD);
  assert.ok(third.dropped.aborted);
  assert.equal(await third.next(), undefined);
  page.held[1]!.release();
  assert.deepEqual(await summary(next), { batches: ["snapshot"], end: "quiet" });
  // One that was read whole costs nothing.
  assert.deepEqual(await summary(t.send(token, 5, ADD)), { batches: ["patch"], end: "quiet" });
});

test("an answer the client reads slowly does not hold the page", async () => {
  const t = table();
  const { token } = t.open();
  const slow = answerOf(t.send(token, 1, ADD));
  // Nobody asks for its records, and its time comes.
  t.clock.advance(3000);
  assert.equal(t.instances.find(token)?.phase.is, "idle");
  // It says that the page has more to say, which the next answer brings.
  const { outputs, end } = await read(slow);
  assert.deepEqual([outputs.length, end], [0, "busy"]);
  assert.deepEqual(await summary(t.send(token, 2)), { batches: ["patch"], end: "quiet" });
});

test("a page that leaves, or whose table closes, is gone and is told so", async () => {
  const t = table();
  const a = t.open();
  const b = t.open();
  answerOf(t.send(a.token, 1, HOLD));
  answerOf(t.send(b.token, 1, HOLD));
  t.instances.leave(a.token);
  assert.equal(t.instances.find(a.token), undefined);
  assert.ok(a.page.signals[0]!.aborted && !b.page.signals[0]!.aborted);
  t.instances.leave(a.token);
  t.instances.close();
  assert.equal(t.instances.size, 0);
  assert.ok(b.page.signals[0]!.aborted);
});

test("a page whose load did not go out whole is not kept, unless its client asked something of it", async () => {
  const t = table();
  const lost = t.open();
  const had = t.open();
  answerOf(t.send(had.token, 1));
  t.instances.forget(lost.token);
  t.instances.forget(had.token);
  assert.equal(t.instances.find(lost.token), undefined);
  assert.equal(t.instances.size, 1);
  answerOf(t.send(had.token, 2));
});

test("a page with more events waiting than it may is ended", async () => {
  const t = table({ maxEvents: 3 });
  const { token } = t.open();
  answerOf(t.send(token, 1, HOLD));
  const three = events(event.click(3), event.click(3), event.click(3));
  answerOf(t.send(token, 2, three));
  const { end } = await read(answerOf(t.send(token, 3, ADD)));
  assert.deepEqual(end, { why: 3, message: "the page has more events waiting than its server keeps" });
  assert.equal(t.instances.size, 0);
});

test("a page with more bytes of events waiting than it may is ended", async () => {
  const t = table({ maxQueuedBytes: 5 });
  const { token } = t.open();
  answerOf(t.send(token, 1, HOLD));
  answerOf(t.send(token, 2, ADD));
  const { end } = await read(answerOf(t.send(token, 3, ADD)));
  assert.ok(typeof end === "object" && end.why === 3);
});

test("tokens are long, random, and of the protocol's form", () => {
  const t = table();
  const tokens = Array.from({ length: 100 }, () => t.open().token);
  assert.equal(new Set(tokens).size, 100);
  for (const token of tokens) assert.match(token, /^[A-Za-z0-9_-]{43}$/);
  // Nothing that prints the table prints one.
  const shown = `${inspect(t.instances, { depth: 9, showHidden: true })} ${JSON.stringify(t.instances)} ${inspect(t.instances.find(tokens[0]!)?.phase)}`;
  assert.ok(!tokens.some((token) => shown.includes(token)));
});
