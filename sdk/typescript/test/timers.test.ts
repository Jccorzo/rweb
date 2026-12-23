// Timers of a page whose logic runs here, as a client sees them: what goes down for one, which
// of its events are handled, and what ends it. The client is the browser that counts the time, so
// no test waits for any.

import assert from "node:assert/strict";
import { test } from "node:test";

import { box, button, text } from "../src/elements.js";
import { ManualClock } from "../src/clock.js";
import { TIMERS } from "../src/limits.js";
import { livePage, type HandlerContext, type LivePage } from "../src/live.js";
import { Site } from "../src/site.js";
import { COMMANDS } from "../src/vocab.js";
import { ByteReader, utf8 } from "../src/wire.js";
import { Client, direct, event, events, response, RESYNC } from "./client.js";

type Does = (ctx: HandlerContext<string>) => void | Promise<void>;

/** A page that shows the names of the timers that came, with a button for each of `buttons`. */
function ticking(buttons: Record<string, Does>, opened?: Does): LivePage<string> {
  const come = (s: string, e: { name: string }) => `${s}${e.name} `;
  return livePage({
    route: "/",
    start: () => "",
    render: (s: string) => box({}, text(s, { key: "came" }), ...Object.keys(buttons).map((key) => button({ key, clickable: true }, text(key)))),
    ...(opened === undefined ? {} : { opened: async (s: string, ctx: HandlerContext<string>) => (await opened(ctx), s) }),
    on: {
      click: Object.fromEntries(
        Object.entries(buttons).map(([key, does]) => [
          key,
          async (s: string, _: unknown, ctx: HandlerContext<string>) => {
            await does(ctx);
            return s;
          },
        ]),
      ),
      timer: { tick: come, tock: come, who: (_, __, ctx) => ctx.request.cookie("who") ?? "nobody" },
    },
  });
}

function open(page: LivePage<string>, logged: string[] = []): Promise<Client> {
  const site = new Site([page], { zstd: "raw", clock: new ManualClock(), log: (m) => logged.push(m) });
  return new Client(direct(site)).load("/");
}

/** What the page asked of the browser about timers. */
function asked(c: Client): unknown[] {
  return c.requests.map((r) => {
    const p = new ByteReader(r.payload);
    if (r.command === COMMANDS.stop_timer.tag) return [r.number, "stop", p.uleb()];
    assert.equal(r.command, COMMANDS.start_timer.tag);
    const ms = p.uleb();
    return [r.number, ms, p.u8() === 1 ? "every" : "once"];
  });
}

test("a timer goes down as a request, and its event runs its handler, once", async () => {
  const c = await open(ticking({ go: (ctx) => ctx.timer("tick", 1500) }));
  // Nothing of the page works while it waits.
  assert.equal(await c.click("go"), "quiet");
  assert.deepEqual(asked(c), [[1, 1500, "once"]]);
  assert.equal(await c.post(events(event.timer(1)), response(1, 0)), "quiet");
  assert.equal(c.text("came"), "tick ");
  // It is over: a client that says otherwise is not heard, and the name is free.
  await c.post(events(event.timer(1)));
  assert.equal(c.text("came"), "tick ");
  await c.click("go");
  assert.deepEqual(asked(c).slice(1), [[2, 1500, "once"]]);
});

test("one that repeats comes until it is stopped, and not once after", async () => {
  const c = await open(
    ticking({
      go: (ctx) => ctx.timer("tick", 1000, { repeat: true }),
      stop: (ctx) => ctx.stopTimer("tick"),
    }),
  );
  await c.click("go");
  await c.post(events(event.timer(1)));
  await c.post(events(event.timer(1)));
  assert.equal(c.text("came"), "tick tick ");
  // Its time came again just before the user stopped it, and the page hears of both at once.
  await c.post(events(event.click(c.id("stop")), event.timer(1)));
  assert.equal(c.text("came"), "tick tick ");
  assert.deepEqual(asked(c), [
    [1, 1000, "every"],
    [2, "stop", 1],
  ]);
  await c.post(response(1, 0), response(2, 0));
  // Stopping what does not run asks for nothing.
  await c.click("stop");
  assert.equal(c.requests.length, 2);
});

test("a page that is behind hears of a timer's time once, however many of them wait", async () => {
  let go!: () => void;
  const gate = new Promise<void>((resolve) => {
    go = resolve;
  });
  const c = await open(
    ticking({
      go: (ctx) => {
        ctx.timer("tick", 1000, { repeat: true });
        ctx.timer("tock", 1000, { repeat: true });
      },
      work: () => gate,
    }),
  );
  await c.click("go");
  // In one request.
  await c.post(events(event.timer(1), event.timer(2), event.timer(1)));
  assert.equal(c.text("came"), "tick tock ");
  // While a handler works.
  const done = c.post(events(event.click(c.id("work")), event.timer(2), event.timer(1), event.timer(2)));
  go();
  assert.equal(await done, "quiet");
  assert.equal(c.text("came"), "tick tock tock tick ");
  // What was heard is not in the way of the next.
  await c.post(events(event.timer(1)));
  assert.equal(c.text("came"), "tick tock tock tick tick ");
});

test("an event that waited for a handler that stopped its timer is dropped", async () => {
  let go!: () => void;
  const gate = new Promise<void>((resolve) => {
    go = resolve;
  });
  const c = await open(
    ticking({
      go: (ctx) => ctx.timer("tick", 1000, { repeat: true }),
      stop: async (ctx) => {
        await gate;
        ctx.stopTimer("tick");
      },
    }),
  );
  await c.click("go");
  const done = c.post(events(event.click(c.id("stop")), event.timer(1)));
  go();
  assert.equal(await done, "quiet");
  assert.equal(c.text("came"), "");
});

test("one that is started again starts over, and one the browser never heard of is taken back", async () => {
  const c = await open(
    ticking({
      go: (ctx) => ctx.timer("tick", 1000),
      twice: (ctx) => {
        ctx.timer("tock", 1000);
        ctx.timer("tock", 2000);
      },
    }),
  );
  await c.click("go");
  await c.click("go");
  // The old one goes first, so that there is room for the new one.
  assert.deepEqual(asked(c), [
    [1, 1000, "once"],
    [2, "stop", 1],
    [3, 1000, "once"],
  ]);
  await c.post(events(event.timer(1), event.timer(3)));
  assert.equal(c.text("came"), "tick ");
  await c.click("twice");
  assert.deepEqual(asked(c).slice(3), [[5, 2000, "once"]]);
});

test("a page has so many timers, none too short, and each with a handler", async () => {
  const timer = Object.fromEntries(Array.from({ length: TIMERS.max + 1 }, (_, i) => [`t${i}`, (s: string) => s]));
  const failed: string[] = [];
  const attempt = (ctx: HandlerContext<string>, name: string, ms: number) => {
    try {
      ctx.timer(name, ms);
    } catch (err) {
      failed.push(String(err));
    }
  };
  const c = await open({
    route: "/",
    start: () => "",
    render: (s) => box({}, text(s), button({ key: "go", clickable: true }, text("Go"))),
    on: {
      click: {
        go: (s, _, ctx) => {
          for (const name of Object.keys(timer)) attempt(ctx, name, 0.5);
          attempt(ctx, "none", 1000);
          attempt(ctx, "t0", Number.NaN);
          return s;
        },
      },
      timer,
    },
  });
  await c.click("go");
  assert.equal(c.requests.length, TIMERS.max);
  assert.deepEqual(asked(c)[0], [1, TIMERS.shortest, "once"]);
  assert.equal(failed.length, 3);
  assert.match(failed[0]!, /16 timers run/);
  assert.match(failed[1]!, /no timer handler named `none`/);
  assert.match(failed[2]!, /NaN milliseconds/);
});

test("a browser that runs none says so, and the page goes on without", async () => {
  const logged: string[] = [];
  const c = await open(ticking({ go: (ctx) => ctx.timer("tick", 1000) }), logged);
  for (const answer of [response(1, 3), response(2, 1, utf8("the page has as many timers as it may"))]) {
    await c.click("go");
    assert.equal(await c.post(answer), "quiet");
  }
  // The name was free again each time: nothing had to be stopped.
  assert.deepEqual(asked(c), [
    [1, 1000, "once"],
    [2, 1000, "once"],
  ]);
  assert.equal(logged.filter((l) => l.includes("the timer `tick`")).length, 1, logged.join("\n"));
});

test("a page may start one as it opens, and a browser that lost it is asked again", async () => {
  const c = await open(ticking({}, (ctx) => ctx.timer("tick", 1000, { repeat: true })));
  await c.post();
  await c.post(RESYNC);
  assert.deepEqual(asked(c), [
    [1, 1000, "every"],
    [1, 1000, "every"],
  ]);
  await c.post(events(event.timer(1)));
  assert.equal(c.text("came"), "tick ");
});

test("a timer's handler sees who sent its event", async () => {
  const c = await open(ticking({ go: (ctx) => ctx.timer("who", 1000, { repeat: true }) }));
  await c.click("go");
  await c.post(events(event.timer(1)));
  assert.equal(c.text("came"), "nobody");
  c.headers["cookie"] = "who=ana";
  await c.post(events(event.timer(1)));
  assert.equal(c.text("came"), "ana");
});
