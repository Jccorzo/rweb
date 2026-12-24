// Pages that change with nothing that comes up (`docs/PROTOCOL.md`, section 11.9): a page says
// that it watches, a held request is answered once the page has drawn, every output has one
// place in one sequence, and what nobody waits for costs nothing. No test waits for time: the
// clock is the test's.

import assert from "node:assert/strict";
import { test } from "node:test";

import { box, button, text } from "../src/elements.js";
import { ManualClock } from "../src/clock.js";
import { Refusal } from "../src/errors.js";
import { DEFAULT_PAGE_LIMITS, type PageLimits } from "../src/limits.js";
import { livePage, type HandlerContext, type WatchContext } from "../src/live.js";
import type { Answer } from "../src/request.js";
import { Site } from "../src/site.js";
import { concat } from "../src/wire.js";
import { Client, decodeAnswer, direct, siteRequest, type End, type Send } from "./client.js";

/** Whatever is ready to run has run: a few turns of the event loop, and no time. */
async function settle(): Promise<void> {
  for (let i = 0; i < 4; i++) await new Promise((resolve) => setImmediate(resolve));
}

/** A value its page follows. */
class Board {
  value = 0;
  readonly followers = new Set<WatchContext<Shown>>();
  /** How often a page asked what the value is. */
  asked = 0;
  stopped = 0;

  set(value: number): void {
    this.value = value;
    for (const f of [...this.followers]) f.wake();
  }
}

interface Shown {
  readonly value: string;
  readonly clicks: number;
}

type Changed = (s: Shown, ctx: HandlerContext<Shown>) => Shown | Promise<Shown>;

function world(bounds: Partial<PageLimits> = {}, changed?: Changed, clock = new ManualClock()) {
  const board = new Board();
  const logged: string[] = [];
  const page = livePage<Shown>({
    route: "/",
    start: () => ({ value: String(board.value), clicks: 0 }),
    render: (s) => box({}, text(s.value, { key: "value" }), text(String(s.clicks), { key: "clicks" }), button({ key: "add", clickable: true }, text("Add"))),
    on: { click: { add: (s) => ({ ...s, clicks: s.clicks + 1 }) } },
    watch: {
      start: (ctx) => {
        board.followers.add(ctx);
        return () => {
          board.followers.delete(ctx);
          board.stopped += 1;
        };
      },
      changed:
        changed ??
        ((s) => {
          board.asked += 1;
          return { ...s, value: String(board.value) };
        }),
    },
  });
  const site = new Site([page], { zstd: "raw", clock, log: (m) => logged.push(m), pageLimits: { ...DEFAULT_PAGE_LIMITS, ...bounds } });
  const client = (headers?: Record<string, string>) => new Client(direct(site), headers);
  /** Loaded, and asked at once, as its token says; it has rested since it was drawn. */
  const open = async (headers?: Record<string, string>) => {
    const c = await client(headers).load("/");
    assert.ok(c.busy, "a page that watches wants its first request at once");
    assert.equal(await c.post(), "quiet");
    assert.ok(c.watching);
    clock.advance(DEFAULT_PAGE_LIMITS.pushInterval);
    return c;
  };
  return { board, clock, site, logged, client, open };
}

/** A held request, its answer read as it comes. */
class Held {
  readonly #parts: Uint8Array[] = [];
  /** Settled once the answer's body is over. */
  readonly #body: Promise<void>;
  over = false;

  private constructor(
    private readonly client: Client,
    readonly answer: Answer,
  ) {
    this.#body = this.#read();
  }

  static async by(site: Site, client: Client, request: Parameters<Send>[0] = client.holdRequest()): Promise<Held> {
    const answer = await site.answer(siteRequest(request));
    assert.equal(answer.status, 200, new TextDecoder().decode(answer.body));
    const headers = Object.fromEntries(answer.headers);
    assert.deepEqual([headers["content-type"], headers["cache-control"]], ["application/x-rweb-output", "no-store"]);
    return new Held(client, answer);
  }

  async #read(): Promise<void> {
    const { stream, body } = this.answer;
    if (stream === undefined) this.#parts.push(body);
    else for (let p = await stream.next(); p !== undefined; p = await stream.next()) this.#parts.push(p);
    this.over = true;
  }

  /** What of it is there once nothing runs, and whether it is over. */
  async now(): Promise<{ outputs: number; over: boolean }> {
    await settle();
    return { outputs: decodeAnswer(concat(this.#parts)).outputs.length, over: this.over };
  }

  /** The kinds of its batches and how it ended, once it is over; its client applies it. */
  async whole(): Promise<{ batches: string[]; watching: boolean; end: End }> {
    await this.#body;
    const from = this.client.batches.length;
    const end = this.client.take(concat(this.#parts));
    return { batches: this.client.batches.slice(from), watching: this.client.watching, end };
  }
}

const WAITS = { outputs: 0, over: false };
const PATCH = { batches: ["patch"], watching: true, end: "quiet" } as const;
const SNAPSHOT = { batches: ["snapshot"], watching: true, end: "quiet" } as const;
const NOTHING = { batches: [], watching: true, end: "quiet" } as const;
/** An answer whose body is over with no last record. */
const CUT = { batches: [], watching: false, end: "cut" } as const;

test("a held request brings what the page draws by itself", async () => {
  const w = world();
  const c = await w.open();
  for (const n of [1, 2, 3]) {
    const held = await Held.by(w.site, c);
    assert.deepEqual(await held.now(), WAITS);
    w.board.set(n);
    assert.deepEqual(await held.whole(), PATCH);
    assert.equal(c.text("value"), String(n));
    w.clock.advance(50);
  }
});

test("what changed between the load and the first request is not missed", async () => {
  const w = world();
  // The state is taken; then the board changes; then the page begins to follow it.
  const before = w.board.followers.add;
  w.board.followers.add = function (ctx) {
    w.board.value = 7;
    return before.call(this, ctx);
  };
  const c = await w.client().load("/");
  assert.equal(c.text("value"), "0");
  assert.equal(await c.post(), "quiet");
  assert.equal(c.text("value"), "7");
});

test("a page that follows nothing has the exchange it had", async () => {
  const page = livePage({ route: "/", start: () => 0, render: (n: number) => box({}, text(String(n))) });
  const site = new Site([page], { zstd: "raw", clock: new ManualClock() });
  const c = await new Client(direct(site)).load("/");
  assert.equal(c.busy, false);
  assert.equal(await c.post(), "quiet");
  assert.equal(c.watching, false);
  // A held request all the same is told at once.
  const held = await Held.by(site, c);
  assert.deepEqual(await held.whole(), { batches: [], watching: false, end: "quiet" });
});

test("a page nobody waits for does not run, and what it missed is one draw", async () => {
  const w = world();
  const c = await w.open();
  const { asked } = w.board;
  for (let n = 1; n <= 1000; n++) w.board.set(n);
  await settle();
  assert.equal(w.board.asked, asked);
  assert.deepEqual(await (await Held.by(w.site, c)).whole(), PATCH);
  assert.equal(c.text("value"), "1000");
  assert.equal(w.board.asked, asked + 1);
});

test("a client that holds nothing sees the change with its next event", async () => {
  const w = world();
  const c = await w.open();
  w.board.set(5);
  assert.equal(await c.click("add"), "quiet");
  assert.deepEqual([c.text("value"), c.text("clicks")], ["5", "1"]);
});

test("an answer to an event does not stay open for a page that changes all the time", async () => {
  // It changes each time it is looked at.
  const w = world({}, (s) => {
    w.board.set(w.board.value + 1);
    return { ...s, value: String(w.board.value) };
  });
  const c = await w.client().load("/");
  assert.equal(await c.post(), "quiet");
  assert.equal(c.text("value"), "1");
  assert.equal(await c.click("add"), "quiet");
  assert.deepEqual([c.text("value"), c.text("clicks")], ["2", "1"]);
});

test("a page draws of its own accord only so often, and an event never waits for that", async () => {
  const w = world();
  const c = await w.open();
  w.board.set(1);
  assert.deepEqual(await (await Held.by(w.site, c)).whole(), PATCH);
  // It drew just now: it draws again after a rest, as things are by then.
  const { asked } = w.board;
  const held = await Held.by(w.site, c);
  w.board.set(2);
  w.board.set(3);
  assert.deepEqual(await held.now(), WAITS);
  w.clock.advance(49);
  assert.deepEqual(await held.now(), WAITS);
  assert.equal(w.board.asked, asked);
  w.clock.advance(1);
  assert.deepEqual(await held.whole(), PATCH);
  assert.equal(c.text("value"), "3");
  assert.equal(w.board.asked, asked + 1);
  w.board.set(4);
  assert.equal(await c.click("add"), "quiet");
  assert.deepEqual([c.text("value"), c.text("clicks")], ["4", "1"]);
});

/** A clock that goes on right after somebody read it, as every real one does. */
class Going extends ManualClock {
  /** How far it goes after it is read next. */
  then = 0;

  override now(): number {
    const now = super.now();
    const { then } = this;
    this.then = 0;
    this.advance(then);
    return now;
  }
}

test("a page that changes just before it has rested draws once it has, whatever the clock does meanwhile", async () => {
  const clock = new Going();
  const w = world({}, undefined, clock);
  const c = await w.open();
  w.board.set(1);
  assert.deepEqual(await (await Held.by(w.site, c)).whole(), PATCH);
  const held = await Held.by(w.site, c);
  assert.deepEqual(await held.now(), WAITS);
  clock.advance(49);
  // It is too early when the answer looks, and no longer when it has looked.
  clock.then = 1;
  w.board.set(2);
  assert.deepEqual(await held.now(), WAITS);
  clock.advance(1);
  assert.deepEqual(await held.whole(), PATCH);
  assert.equal(c.text("value"), "2");
});

test("a held answer is over in time with nothing in it, and the page is not idle until then", async () => {
  const w = world({ waitBound: 20_000, idleExpiry: 5_000, sweepEvery: 1_000 });
  const c = await w.open();
  const held = await Held.by(w.site, c);
  w.clock.advance(19_999);
  assert.deepEqual(await held.now(), WAITS);
  w.clock.advance(1);
  assert.deepEqual(await held.whole(), NOTHING);
  w.clock.advance(4_999);
  assert.equal(w.site.openPages, 1);
  assert.equal(w.board.stopped, 0);
  // Nobody asks any more, and the page is changed all the time: it expires all the same.
  w.board.set(1);
  w.clock.advance(1_000);
  assert.equal(w.site.openPages, 0);
  assert.equal(w.board.stopped, 1);
  assert.equal(w.board.followers.size, 0);
  const late = await c.send(c.holdRequest());
  assert.equal(late.status, 410);
});

test("work that a change begins goes down as it goes", async () => {
  const doing: (() => void)[] = [];
  const w = world({}, async (s, ctx) => {
    if (w.board.value === 0) return s;
    ctx.show({ ...s, value: "..." });
    await new Promise<void>((resolve) => doing.push(resolve));
    return { ...s, value: String(w.board.value) };
  });
  const c = await w.open();
  let held = await Held.by(w.site, c);
  w.board.set(1);
  assert.deepEqual(await held.now(), { outputs: 1, over: false });
  doing.pop()!();
  // It rests between two draws of one answer too.
  assert.deepEqual(await held.now(), { outputs: 1, over: false });
  w.clock.advance(50);
  assert.deepEqual(await held.whole(), { ...PATCH, batches: ["patch", "patch"] });
  assert.equal(c.text("value"), "1");
  // Work that takes longer than an answer goes on in the next.
  w.clock.advance(50);
  held = await Held.by(w.site, c);
  w.board.set(2);
  assert.deepEqual(await held.now(), { outputs: 1, over: false });
  w.clock.advance(3_000);
  assert.deepEqual(await held.whole(), { ...PATCH, end: "busy" });
  held = await Held.by(w.site, c);
  assert.deepEqual(await held.now(), WAITS);
  doing.pop()!();
  assert.deepEqual(await held.whole(), PATCH);
  assert.equal(c.text("value"), "2");
});

test("a page that is done watching says so, once it showed the last of it", async () => {
  const w = world();
  const c = await w.open();
  const held = await Held.by(w.site, c);
  const [ctx] = [...w.board.followers];
  w.board.set(9);
  ctx!.done();
  assert.equal(w.board.stopped, 1);
  assert.deepEqual(await held.whole(), { ...PATCH, watching: false });
  assert.equal(c.text("value"), "9");
  // Nothing it is told after that counts, and it is not stopped twice.
  ctx!.wake();
  ctx!.done();
  assert.deepEqual(await (await Held.by(w.site, c)).whole(), { ...NOTHING, watching: false });
  assert.deepEqual([w.board.stopped, w.board.asked], [1, 2]);
  // One that is done while a request is held ends its answer.
  const other = await w.open();
  const waiting = await Held.by(w.site, other);
  assert.deepEqual(await waiting.now(), WAITS);
  [...w.board.followers][0]!.done();
  assert.deepEqual(await waiting.whole(), { ...NOTHING, watching: false });
});

test("a page may be done before it has begun", async () => {
  let stopped = 0;
  const page = livePage({
    route: "/",
    start: () => 0,
    render: (n: number) => box({}, text(String(n), { key: "n" })),
    watch: {
      start: (ctx) => {
        ctx.done();
        return () => {
          stopped += 1;
        };
      },
      changed: (n) => n + 1,
    },
  });
  const c = await new Client(direct(new Site([page], { zstd: "raw", clock: new ManualClock() }))).load("/");
  assert.equal(stopped, 1);
  assert.equal(await c.post(), "quiet");
  assert.deepEqual([c.text("n"), c.watching], ["1", false]);
});

test("a client that misses an output gets the page whole, and one that misses none does not", async () => {
  const w = world();
  const c = await w.open();
  // The output went down, and its client gave the answer up without having it.
  let held = await Held.by(w.site, c);
  w.board.set(1);
  await settle();
  held.answer.undelivered?.();
  assert.deepEqual(await (await Held.by(w.site, c)).whole(), SNAPSHOT);
  assert.equal(c.text("value"), "1");
  w.clock.advance(50);
  // The same, and what comes next is an event.
  held = await Held.by(w.site, c);
  w.board.set(2);
  await settle();
  const from = c.batches.length;
  assert.equal(await c.click("add"), "quiet");
  assert.deepEqual(c.batches.slice(from), ["snapshot"]);
  assert.deepEqual([c.text("value"), c.text("clicks")], ["2", "1"]);
  // Nothing was on its way: nothing is made good.
  w.clock.advance(50);
  held = await Held.by(w.site, c);
  assert.deepEqual(await held.now(), WAITS);
  held.answer.undelivered?.();
  w.board.set(3);
  assert.deepEqual(await (await Held.by(w.site, c)).whole(), PATCH);
  held = await Held.by(w.site, c);
  assert.equal(await c.click("add"), "quiet");
  assert.equal(c.batches.at(-1), "patch");
  assert.deepEqual([c.text("value"), c.text("clicks")], ["3", "2"]);
});

test("a request that comes ends the held answer before it, and leaves its connection alone", async () => {
  const w = world();
  const c = await w.open();
  const first = await Held.by(w.site, c);
  const second = await Held.by(w.site, c);
  assert.deepEqual(await first.whole(), CUT);
  assert.equal(first.answer.stream!.dropped.aborted, false);
  assert.deepEqual(await second.now(), WAITS);
  assert.equal(await c.click("add"), "quiet");
  assert.deepEqual(await second.whole(), CUT);
  assert.equal(second.answer.stream!.dropped.aborted, false);
  assert.equal(w.site.openPages, 1);
});

test("a held request's number is the last applied one's", async () => {
  const w = world();
  const c = await w.open();
  assert.equal(await c.click("add"), "quiet");
  // An older one was overtaken on its way: nothing changes.
  const held = await Held.by(w.site, c);
  assert.equal((await c.send(c.holdRequest({ "x-rweb-wait": "1" }))).status, 409);
  assert.deepEqual(await held.now(), WAITS);
  const ahead = await Held.by(w.site, c, c.holdRequest({ "x-rweb-wait": "3" }));
  assert.deepEqual((await ahead.whole()).end, { why: 2, message: "a request held after request 3 came after request 2" });
  assert.equal(w.site.openPages, 0);
  // Before any events request there is nothing to hold.
  const early = await w.client().load("/");
  const none = await Held.by(w.site, early, early.holdRequest({ "x-rweb-wait": "1" }));
  assert.deepEqual((await none.whole()).end, { why: 2, message: "a request held after request 1 came after request 0" });
});

test("a page that is left ends its held answer at once, and follows nothing more", async () => {
  const w = world();
  const c = await w.open();
  const held = await Held.by(w.site, c);
  const [ctx] = [...w.board.followers];
  const gone = await c.send(c.request(0, new Uint8Array(), { "x-rweb-leave": "1" }));
  assert.equal(gone.status, 204);
  assert.deepEqual(await held.whole(), CUT);
  assert.deepEqual([w.site.openPages, w.board.stopped, w.board.followers.size], [0, 1, 0]);
  assert.ok(ctx!.signal.aborted);
  // What still tells it of a change tells nobody.
  ctx!.wake();
  ctx!.done();
  assert.equal(w.board.stopped, 1);
});

test("a page whose request is held keeps its place in a full table, and one whose client went gives way", async () => {
  const w = world({ maxInstances: 1 });
  const c = await w.open();
  const held = await Held.by(w.site, c);
  await assert.rejects(w.client().load("/"));
  assert.deepEqual(await held.now(), WAITS);
  held.answer.undelivered?.();
  const next = await w.client().load("/");
  assert.equal(next.text("value"), "0");
  assert.equal((await c.send(c.holdRequest())).status, 410);
});

test("a page that ends by itself says so in the held answer", async () => {
  for (const [thrown, end] of [
    [new Refusal("signed out"), { why: 1, message: "signed out" }],
    [new Error("the board fell down"), { why: 0, message: "the page failed on its server" }],
  ] as const) {
    const w = world({}, (s) => {
      if (w.board.value > 0) throw thrown;
      return s;
    });
    const c = await w.open();
    const held = await Held.by(w.site, c);
    w.board.set(1);
    assert.deepEqual((await held.whole()).end, end);
    assert.deepEqual([w.site.openPages, w.board.stopped], [0, 1]);
  }
});

test("a page that cannot begin or stop watching is an error of the page's, and no more", async () => {
  const w = world();
  w.board.followers.add = () => {
    throw new Error("no board");
  };
  const c = await w.client().load("/");
  assert.ok(c.busy);
  assert.deepEqual(await c.post(), { why: 0, message: "the page failed on its server" });
  assert.match(w.logged[0]!, /it could not begin to watch: Error: no board/);
  const other = world();
  other.board.followers.delete = () => {
    throw new Error("the board is stuck");
  };
  await other.open();
  other.site.close();
  assert.equal(other.site.openPages, 0);
  assert.match(other.logged[0]!, /could not stop watching: Error: the board is stuck/);
});

test("a page that runs for a change sees the last request it got, not its load", async () => {
  const seen: (string | undefined)[] = [];
  const w = world({}, (s, ctx) => {
    seen.push(ctx.request.cookie("session"));
    return s;
  });
  const c = await w.client({ cookie: "session=load" }).load("/");
  c.headers["cookie"] = "session=first";
  assert.equal(await c.post(), "quiet");
  c.headers["cookie"] = "session=held";
  const held = await Held.by(w.site, c);
  w.clock.advance(50);
  w.board.set(1);
  await settle();
  assert.deepEqual(seen, ["first", "held"]);
  assert.deepEqual(await held.now(), WAITS);
});
