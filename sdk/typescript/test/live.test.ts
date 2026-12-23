// A page whose logic runs here, as a client sees it: events and what they may do, handlers one
// at a time, the edit counts its writes carry, who is asking, and requests to the browser. The
// client sends to the site without HTTP; no test waits for time.

import assert from "node:assert/strict";
import { test } from "node:test";

import type { Desc } from "../src/build.js";
import { box, button, checkbox, form, heading, image, link, link_box, list, list_rest, option, paragraph, select, strong, text, text_input } from "../src/elements.js";
import { ManualClock } from "../src/clock.js";
import { LoadError, Refusal, RequestError } from "../src/errors.js";
import { livePage, type HandlerContext, type LivePage } from "../src/live.js";
import { Site, type SiteOptions } from "../src/site.js";
import { dump } from "../src/text.js";
import { COMMANDS } from "../src/vocab.js";
import { utf8 } from "../src/wire.js";
import { Client, concatAnswer, decodeStream, direct, event, events, HOST, response, RESYNC, siteRequest } from "./client.js";

/** A promise the test settles. */
function gate<T = void>(): { opened: Promise<T>; open: (v: T) => void } {
  let open!: (v: T) => void;
  const opened = new Promise<T>((resolve) => {
    open = resolve;
  });
  return { opened, open };
}

interface World {
  readonly site: Site;
  readonly clock: ManualClock;
  readonly logged: string[];
  client(headers?: Record<string, string>): Client;
}

function world(page: LivePage<any>, options: SiteOptions = {}): World {
  const logged: string[] = [];
  const clock = new ManualClock();
  const site = new Site([page], { zstd: "raw", clock, log: (m) => logged.push(m), ...options });
  return { site, clock, logged, client: (headers) => new Client(direct(site), headers) };
}

const counter = livePage({
  route: "/",
  start: () => ({ n: 0 }),
  render: ({ n }) => box({}, text(String(n), { key: "count" }), button({ key: "add", clickable: true }, text("Add"))),
  on: { click: { add: ({ n }) => ({ n: n + 1 }) } },
});

test("a click runs its handler and the change comes down as a patch", async () => {
  const w = world(counter);
  const c = await w.client().load("/");
  assert.equal(c.busy, false);
  assert.equal(c.text("count"), "0");
  assert.equal(await c.click("add"), "quiet");
  assert.equal(c.text("count"), "1");
  // Several events in one request are handled in order.
  const add = event.click(c.id("add"));
  assert.equal(await c.post(events(add, add), events(add)), "quiet");
  assert.equal(c.text("count"), "4");
  assert.deepEqual(c.batches, ["patch", "patch"]);
  // Nothing to say: no output at all.
  assert.equal(await c.post(), "quiet");
  assert.deepEqual(c.batches.length, 2);
  // Another client has a page of its own.
  assert.equal((await w.client().load("/")).text("count"), "0");
});

test("handlers run one at a time, and what they show on the way comes down", async () => {
  const gates = [gate(), gate()];
  let running = 0;
  const w = world(
    livePage({
      route: "/",
      start: () => ({ said: "", busy: false }),
      render: (s) => box({}, text(s.said, { key: "said" }), button({ key: "work", clickable: true }, text("Work"))),
      on: {
        click: {
          work: async (s, _, ctx) => {
            assert.equal(++running, 1, "two handlers at once");
            ctx.show({ ...s, said: `${s.said}(` });
            await gates.shift()!.opened;
            running -= 1;
            // What it was given is the state it began with.
            return { ...s, said: `${s.said}()` };
          },
        },
      },
    }),
  );
  const c = await w.client().load("/");
  const [first, second] = gates;
  const work = event.click(c.id("work"));
  c.seq = 1;
  const a = await w.site.answer(siteRequest(c.request(1, events(work, work))));
  c.take((await a.stream!.next())!);
  assert.equal(c.text("said"), "(");
  first!.open();
  c.take((await a.stream!.next())!);
  assert.equal(c.text("said"), "()(");
  second!.open();
  assert.equal(c.take(await concatAnswer(a)), "quiet");
  assert.equal(c.text("said"), "()()");
});

test("an event that waited is dropped when the handler before it left nothing that takes it", async () => {
  const g = gate();
  let calls = 0;
  const w = world(
    livePage({
      route: "/",
      start: () => ["a", "b"],
      render: (rows: string[]) => box({}, ...rows.map((r) => button({ key: r, clickable: true }, text(r)))),
      on: {
        click: {
          a: async (rows) => {
            calls += 1;
            await g.opened;
            return rows.slice(1);
          },
          b: (rows) => {
            calls += 1;
            return [...rows, "c"];
          },
        },
      },
    }),
  );
  const c = await w.client().load("/");
  const [a, b] = [event.click(c.id("a")), event.click(c.id("b"))];
  // The row is removed by the first click: the second one on it has nothing to act on.
  const done = c.post(events(a, a, b));
  g.open();
  assert.equal(await done, "quiet");
  assert.equal(calls, 2);
  assert.ok(c.id("b") > 0 && c.id("c") > 0);
  assert.deepEqual(w.logged, []);
});

/** A page with a list, an input and buttons that writes down what its handlers hear; `hold` waits for the gate. */
function listener(options: SiteOptions = {}) {
  const heard: string[] = [];
  const g = gate();
  const w = world(
    livePage({
      route: "/",
      start: () => 0,
      render: () =>
        form(
          { key: "all" },
          button({ key: "hold", clickable: true }, text("Hold")),
          button({ key: "add", clickable: true }, text("Add")),
          text_input("", { key: "name", name: "name", report: "edit" }),
          button({ key: "send", submits: true }, text("Send")),
          list({ key: "rows", total_rows: 5000, row_height: 24 }, list_rest({})),
          list({ key: "others", total_rows: 9, row_height: 24 }, list_rest({})),
        ),
      on: {
        click: {
          hold: async (s) => {
            await g.opened;
            return s;
          },
          add: (s) => (heard.push("add"), s),
        },
        value: { name: (s, e) => (heard.push(`name ${e.value}`), s) },
        submit: { all: (s, e) => (heard.push(`sent ${e.text("name")}`), s) },
        viewport: {
          rows: (s, e) => (heard.push(`rows ${e.first} to ${e.last}`), s),
          others: (s, e) => (heard.push(`others ${e.first} to ${e.last}`), s),
        },
      },
    }),
    options,
  );
  return { w, heard, open: () => g.open() };
}

test("of what waits, an input's newest value and a list's newest rows are heard, each in the older one's place", async () => {
  const name = (n: number, edits: number, value: string) => event.value(n, edits, value);
  const cases: [string, (id: (key: string) => number) => Uint8Array[], string[]][] = [
    ["rows of one list", (id) => Array.from({ length: 2048 }, (_, i) => event.viewport(id("rows"), i, i + 1)), ["rows 2047 to 2048"]],
    [
      "rows of two lists, and a click between",
      (id) => [event.viewport(id("rows"), 1, 2), event.click(id("add")), event.viewport(id("others"), 1, 2), event.viewport(id("rows"), 3, 4), event.click(id("add"))],
      ["rows 3 to 4", "add", "others 1 to 2", "add"],
    ],
    ["values of one input, and a click between", (id) => [name(id("name"), 1, "a"), event.click(id("add")), name(id("name"), 2, "ab"), name(id("name"), 3, "abc")], ["name abc", "add"]],
    [
      "a value after a submit that carries its input",
      (id) => [name(id("name"), 1, "a"), event.submit(id("all"), [{ node: id("name"), name: "name", edits: 1, state: { text: "a" } }]), name(id("name"), 2, "ab"), name(id("name"), 3, "abc")],
      ["name a", "sent a", "name abc"],
    ],
    ["a value that is no newer", (id) => [name(id("name"), 2, "ab"), name(id("name"), 1, "a")], ["name ab"]],
  ];
  for (const [what, sent, expected] of cases) {
    // They come in one request, and no handler runs.
    const once = listener();
    const c = await once.w.client().load("/");
    assert.equal(await c.post(events(...sent((key) => c.id(key)))), "quiet");
    assert.deepEqual(once.heard, expected, what);
    // Each comes with a request of its own while a handler runs. No more may wait than are heard
    // (and the value that is no newer, which goes last until its turn).
    const held = listener({ pageLimits: { maxEvents: Math.max(2, expected.length) } });
    const d = await held.w.client().load("/");
    const waits = [event.click(d.id("hold")), ...sent((key) => d.id(key))];
    const answers = [];
    for (const e of waits) {
      d.seq += 1;
      answers.push(await held.w.site.answer(siteRequest(d.request(d.seq, events(e)))));
    }
    assert.deepEqual(held.heard, [], what);
    held.open();
    assert.equal(d.take(await concatAnswer(answers.at(-1)!)), "quiet", what);
    assert.deepEqual(held.heard, expected, what);
    assert.deepEqual(held.w.logged, []);
  }
});

test("a handler that takes longer than an answer stays open goes on, and the next answer brings the rest", async () => {
  const g = gate();
  const w = world(
    livePage({
      route: "/",
      start: () => "",
      render: (s) => box({}, text(s, { key: "said" }), button({ key: "work", clickable: true }, text("Work"))),
      on: {
        click: {
          work: async () => {
            await g.opened;
            return "done";
          },
        },
      },
    }),
  );
  const c = await w.client().load("/");
  c.seq = 1;
  const a = await w.site.answer(siteRequest(c.request(1, events(event.click(c.id("work"))))));
  const rest = concatAnswer(a);
  w.clock.advance(3000);
  assert.equal(c.take(await rest), "busy");
  // It finishes while nobody asks.
  g.open();
  await g.opened;
  assert.equal(await c.post(), "quiet");
  assert.equal(c.text("said"), "done");
  assert.deepEqual(c.batches, ["patch"]);
});

test("a page with more to say than one answer holds ends it with `busy`", async () => {
  const w = world(
    livePage({
      route: "/",
      start: () => 0,
      render: (n) => box({}, text(String(n), { key: "n" }), button({ key: "run", clickable: true }, text("Run"))),
      on: {
        click: {
          run: async (_, __, ctx) => {
            for (let n = 1; n < 5; n++) {
              ctx.show(n);
              // Two turns: each value is an output of its own.
              for (let i = 0; i < 2; i++) await new Promise((r) => setImmediate(r));
            }
            return 5;
          },
        },
      },
    }),
    { pageLimits: { maxAnswerOutputs: 2 } },
  );
  const c = await w.client().load("/");
  assert.equal(await c.click("run"), "busy");
  assert.equal(c.batches.length, 2);
  let end = await c.post();
  while (end === "busy") end = await c.post();
  assert.equal(end, "quiet");
  assert.equal(c.text("n"), "5");
});

test("an event the view does not take as it is now is dropped, and nothing ends", async () => {
  const done: string[] = [];
  const did = (what: string) => (s: number) => {
    done.push(what);
    return s + 1;
  };
  const w = world(
    livePage({
      route: "/",
      start: () => 0,
      render: (n) =>
        box(
          { key: "all" },
          ...(n === 0 ? [button({ key: "once", clickable: true }, text("Once"))] : []),
          button({ key: "off", clickable: true, disabled: true }, text("Off")),
          button({ key: "pending", clickable: true, pending: true }, text("Pending")),
          button({ key: "plain" }, text("Plain")),
          form({ key: "closed" }, text_input("", { key: "ro", name: "ro", read_only: true, report: "edit" }), button({ submits: true, disabled: true }, text("Send"))),
          text_input("", { key: "short", max_length: 2, report: "edit" }),
          text_input("", { key: "disabled", disabled: true, report: "edit" }),
          checkbox({ key: "check" }),
          select({ key: "size", value: "s" }, option("S", { value: "s" }), option("L", { value: "l", disabled: true })),
        ),
      on: {
        click: { all: did("all"), once: did("once"), off: did("off"), pending: did("pending"), plain: did("plain") },
        value: { ro: did("ro"), short: did("short"), disabled: did("disabled"), check: did("check as text") },
        change: { check: did("check"), size: did("size"), short: did("short as change") },
        submit: { closed: did("closed"), all: did("all as a form") },
      },
    }),
  );
  const c = await w.client().load("/");
  const id = (k: string) => c.id(k);
  const refused = [
    event.click(999),
    event.click(id("all")),
    event.click(id("off")),
    event.click(id("pending")),
    event.click(id("plain")),
    event.value(id("ro"), 1, "x"),
    event.value(id("disabled"), 1, "x"),
    event.value(id("short"), 1, "abc"),
    event.value(id("short"), 1, "a\n"),
    event.value(id("check"), 1, "x"),
    event.change(id("check"), 1, { text: "x" }),
    event.change(id("check"), 1, { chosen: "s" }),
    event.change(id("short"), 1, { text: "x" }),
    event.change(id("size"), 1, { chosen: "l" }),
    event.change(id("size"), 1, { chosen: "xl" }),
    event.change(id("size"), 1, true),
    event.submit(id("closed"), []),
    event.submit(id("all"), []),
  ];
  assert.equal(await c.post(...refused.map((e) => events(e))), "quiet");
  assert.deepEqual(done, []);
  // The second of two clicks finds the button gone: the page drew itself in between.
  assert.equal(await c.post(events(event.click(id("once")), event.click(id("once")))), "quiet");
  assert.deepEqual(done, ["once"]);
  assert.equal(await c.post(events(event.value(id("short"), 1, "😀é"), event.change(id("check"), 1, true), event.change(id("size"), 1, { chosen: undefined }))), "quiet");
  assert.deepEqual(done, ["once", "short", "check", "size"]);
});

test("a link, an image, a form and text are no nodes to click, whatever a client says", async () => {
  const seen: string[] = [];
  const click = (key: string) => (n: number) => {
    seen.push(key);
    return n + 1;
  };
  const keys = ["title", "words", "bold", "next", "dot", "card", "entry"];
  const w = world(
    livePage({
      route: "/",
      start: () => 1,
      render: (n) =>
        box(
          { key: "all", clickable: true },
          heading({ key: "title", heading_level: n, clickable: true }, text("Orders")),
          paragraph({ key: "words", clickable: true }, text("See "), strong("the", { key: "bold", clickable: true }), link("next", { key: "next", href: `/orders?page=${n}`, clickable: true })),
          image("A dot", { key: "dot", src: "/dot.png", image_width: 4, image_height: 3, clickable: true }),
          link_box({ key: "card", href: "/", clickable: true }, text("Home")),
          form({ key: "entry", clickable: true }, button({ submits: true }, text("Send"))),
        ),
      on: { click: Object.fromEntries(["all", ...keys].map((k) => [k, click(k)])) },
    }),
  );
  const c = await w.client().load("/");
  assert.equal(await c.post(events(...keys.map((k) => event.click(c.id(k))))), "quiet");
  assert.deepEqual(seen, []);
  assert.deepEqual(c.batches, []);
  // The box around them is one, and what it changes in them comes down as a patch.
  assert.equal(await c.click("all"), "quiet");
  assert.deepEqual(seen, ["all"]);
  assert.deepEqual(c.batches, ["patch"]);
  assert.match(dump(c.tree), /heading .*heading_level=2/);
  assert.match(dump(c.tree), /href="\/orders\?page=2"/);
  assert.deepEqual(w.logged, []);
});

test("an event names its node by the keys on the way to it, and only a page's own handlers are called", async () => {
  const seen: unknown[] = [];
  const w = world(
    livePage({
      route: "/",
      start: () => 0,
      render: () =>
        box({ key: "list" }, box({ key: "row 7" }, box({}, button({ key: "remove", clickable: true }, text("x")))), button({ key: "constructor", clickable: true }, text("?")), button({ clickable: true }, text("no key"))),
      on: {
        click: {
          remove: (s, e) => {
            seen.push(e);
            return s;
          },
        },
      },
    }),
  );
  const c = await w.client().load("/");
  await c.click("remove");
  assert.deepEqual(seen, [{ type: "click", key: "remove", keys: ["list", "row 7", "remove"] }]);
  assert.equal(await c.click("constructor"), "quiet");
  assert.equal(await c.click("constructor"), "quiet");
  assert.equal(await c.post(events(event.click(c.id("constructor") + 2))), "quiet");
  // Said once per page and kind of event.
  assert.equal(w.logged.length, 1, w.logged.join("\n"));
  assert.match(w.logged[0]!, /a click on the node with key "constructor" has no handler/);
});

interface Form {
  readonly name: string;
  readonly gift: boolean;
  readonly said: string;
}

const order = livePage({
  route: "/order",
  start: (): Form => ({ name: "", gift: false, said: "" }),
  render: (s) =>
    box(
      {},
      text(s.said, { key: "said" }),
      form(
        { key: "order" },
        text_input(s.name, { key: "name", name: "name", report: "edit", max_length: 5 }),
        text_input("", { key: "note", name: "note" }),
        checkbox({ key: "gift", name: "gift", checked: s.gift }),
        select({ key: "size", name: "size", value: "s" }, option("S", { value: "s" }), option("L", { value: "l" })),
        button({ key: "send", submits: true }, text("Send")),
      ),
    ),
  on: {
    value: { name: (s, e) => ({ ...s, name: e.value.toUpperCase() }) },
    change: { gift: (s, e) => ({ ...s, gift: e.state === true, said: `gift ${e.state}` }) },
    submit: {
      order: (s, e) => {
        const said = `${e.text("name")}/${e.text("note")}/${e.on("gift")}/${e.chosen("size")} of ${[...e.fields.keys()]}`;
        return e.text("name") === "" ? { ...s, said: "a name is needed" } : { name: "", gift: false, said };
      },
    },
  },
});

/** The value of property `name` of node `key`, as the client holds it. */
function edits(c: Client, key: string): string {
  return [...c.tree.get(c.id(key))!.props.values()].filter((v) => v.type === "count").map((v) => v.value).join(",");
}

test("what the page writes to a control says which edit it has heard of", async () => {
  const w = world(order);
  const c = await w.client().load("/order");
  const name = c.id("name");
  const typed = (n: number, t: string) => events(event.value(name, n, t));
  assert.equal(await c.post(typed(1, "a")), "quiet");
  assert.equal(c.tree.get(name)!.text, "A");
  assert.equal(edits(c, "name"), "5,1");
  // One that says no more than the page knows already is not newer: handled, but it takes no state.
  await c.post(typed(3, "abc"));
  assert.equal(c.tree.get(name)!.text, "ABC");
  assert.equal(edits(c, "name"), "5,3");
  // An older count is of an older time: dropped.
  await c.post(typed(2, "zz"));
  assert.equal(c.tree.get(name)!.text, "ABC");
  await c.post(events(event.change(c.id("gift"), 1, true)));
  assert.equal(c.text("said"), "gift true");
});

test("a submit gives every named control as the user left it, and nothing else a client says", async () => {
  const w = world(order);
  const c = await w.client().load("/order");
  // Validation: the page's to say.
  await c.post(events(c.submitEvent("order")));
  assert.equal(c.text("said"), "a name is needed");
  c.edit("name", { text: "ada" });
  c.edit("note", { text: "hi" });
  c.edit("gift", true);
  c.edit("size", { chosen: "l" });
  await c.post(events(c.submitEvent("order")));
  assert.equal(c.text("said"), "ada/hi/true/l of name,note,gift,size");
  // The page emptied its form: writes based on the counts the submit carried.
  assert.equal(c.tree.get(c.id("name"))!.text, "");
  assert.equal(edits(c, "name"), "5,1");
  assert.equal(edits(c, "note"), "1");

  // A client that leaves controls out, names them its own way, or gives what a control cannot be.
  const f = c.id("order");
  const field = (key: string, name: string, n: number, state: any) => ({ node: c.id(key), name, edits: n, state });
  await c.post(events(event.submit(f, [field("name", "gift", 2, { text: "bob" }), field("gift", "gift", 2, { text: "yes" }), field("size", "size", 2, { chosen: "xxl" }), field("said", "said", 9, { text: "me" })])));
  assert.equal(c.text("said"), "bob//false/s of name,note,gift,size");
  await c.post(events(event.submit(f, [field("name", "name", 3, { text: "longer than five" })])));
  assert.equal(c.text("said"), "a name is needed");
});

test("a refusal ends the page with its message; any other failure says only that it failed", async () => {
  const w = world(
    livePage({
      route: "/",
      start: () => 0,
      render: (n) => {
        if (n > 0) throw new Error("the render's secret");
        return box({}, ...["refuse", "throw", "reject", "draw", "wait"].map((key) => button({ key, clickable: true }, text(key))));
      },
      on: {
        click: {
          refuse: () => {
            throw new Refusal("sign in first");
          },
          throw: () => {
            throw new Error("the handler's secret");
          },
          reject: () => Promise.reject(new Error("the promise's secret")),
          draw: () => 1,
          wait: (_, __, ctx) => new Promise((_, reject) => ctx.signal.addEventListener("abort", () => reject(ctx.signal.reason))),
        },
      },
    }),
  );
  for (const [key, why, message, secret] of [
    ["refuse", 1, "sign in first", undefined],
    ["throw", 0, "the page failed on its server", /a handler failed: Error: the handler's secret/],
    ["reject", 0, "the page failed on its server", /a handler failed: Error: the promise's secret/],
    ["draw", 0, "the page failed on its server", /its render failed: Error: the render's secret/],
  ] as const) {
    w.logged.length = 0;
    const c = await w.client().load("/");
    assert.deepEqual(await c.click(key), { why, message }, key);
    assert.equal(w.logged.length, secret === undefined ? 0 : 1, w.logged.join("\n"));
    if (secret !== undefined) assert.match(w.logged[0]!, secret);
    assert.ok(!w.logged.join().includes(c.token));
    // It is gone.
    assert.equal((await c.send(c.request(2))).status, 410);
    assert.equal(w.site.openPages, 0);
  }
});

test("a failure while no answer is open is told by the next one", async () => {
  const g = gate();
  const w = world(
    livePage({
      route: "/",
      start: () => 0,
      render: () => button({ key: "work", clickable: true }, text("Work")),
      on: {
        click: {
          work: async () => {
            await g.opened;
            throw new Refusal("no longer");
          },
        },
      },
    }),
  );
  const c = await w.client().load("/");
  c.seq = 1;
  const rest = concatAnswer(await w.site.answer(siteRequest(c.request(1, events(event.click(c.id("work")))))));
  w.clock.advance(3000);
  assert.equal(c.take(await rest), "busy");
  g.open();
  await g.opened;
  assert.deepEqual(await c.post(), { why: 1, message: "no longer" });
  assert.equal((await c.send(c.request(3))).status, 410);
});

test("a handler sees who sent its event, not who loaded the page", async () => {
  const seen: (string | undefined)[] = [];
  const w = world(
    livePage({
      route: "/",
      capabilities: ["OriginKvStore"],
      start: (ctx) => {
        seen.push(ctx.request.cookie("session"));
        return 0;
      },
      render: () => button({ key: "go", clickable: true }, text("Go")),
      on: {
        click: {
          go: async (n, _, ctx) => {
            seen.push(ctx.request.cookie("session"), ctx.request.header("X-Two"), ctx.request.header("x-rweb-page"));
            await ctx.store.get("k");
            seen.push(ctx.request.cookie("session"));
            return n;
          },
        },
      },
    }),
  );
  const c = await w.client({ cookie: "a=1; session=load" }).load("/");
  c.headers["cookie"] = "session=click; session=second";
  c.headers["x-two"] = "2";
  await c.click("go");
  c.headers["cookie"] = "other=1";
  await c.post(response(1, 0, Uint8Array.of(0)));
  assert.deepEqual(seen, ["load", "click", "2", undefined, undefined]);
});

/** A page whose one button runs `f` and shows what came of it. */
function asks(f: (ctx: HandlerContext<string>) => Promise<unknown>, capabilities: LivePage<string>["capabilities"] = ["OriginKvStore", "Navigator"]): LivePage<string> {
  return livePage({
    route: "/",
    capabilities,
    start: () => "",
    render: (s) => box({}, text(s, { key: "said" }), button({ key: "go", clickable: true }, text("Go"))),
    on: {
      click: {
        go: (_, __, ctx) =>
          f(ctx).then(
            (v) => `ok ${JSON.stringify(v ?? null)}`,
            (e) => (e instanceof RequestError ? `${e.failure}: ${e.message}` : `unexpected ${e}`),
          ),
      },
    },
  });
}

test("a page asks its browser and hears the answer with the next request", async () => {
  const w = world(
    asks(async ({ store, navigate }) => {
      const had = await store.get("draft");
      await store.set("draft", "hé");
      await store.remove("old");
      await navigate("/next");
      return had;
    }),
  );
  const c = await w.client().load("/");
  // Waiting for the browser is not work: the answer ends at once.
  assert.equal(await c.click("go"), "quiet");
  assert.equal(await c.post(response(1, 0, Uint8Array.of(1, ...utf8("it")))), "quiet");
  assert.equal(await c.post(response(2, 0)), "quiet");
  assert.equal(await c.post(response(3, 0)), "quiet");
  assert.equal(await c.post(response(4, 0)), "quiet");
  assert.equal(c.text("said"), 'ok "it"');
  assert.deepEqual(
    c.requests.map((r) => [r.number, r.command, new TextDecoder().decode(r.payload)]),
    [
      [1, COMMANDS.store_get.tag, "draft"],
      [2, COMMANDS.store_set.tag, "\x05drafthé"],
      [3, COMMANDS.store_remove.tag, "old"],
      [4, COMMANDS.navigate.tag, "/next"],
    ],
  );
});

test("how a request of the page can fail", async () => {
  const run = async (page: LivePage<string>, ...bodies: Uint8Array[]) => {
    const c = await world(page).client().load("/");
    await c.click("go");
    for (const b of bodies) await c.post(b);
    return c.text("said");
  };
  const get = asks(({ store }) => store.get("k"));
  assert.equal(await run(get, response(1, 0, Uint8Array.of(0))), "ok null");
  assert.equal(await run(get, response(1, 1, utf8("disk full"))), "error: disk full");
  assert.equal(await run(get, response(1, 2, utf8("not granted"))), "refused: not granted");
  assert.match(await run(get, response(1, 3)), /^unsupported: /);
  assert.equal(await run(get, response(1, 77, utf8("new"))), "error: new");
  assert.match(await run(get, response(1, 0, Uint8Array.of(9, 9))), /^error: .*malformed/);
  // An answer to nothing that was asked is nothing, whoever sends it.
  assert.equal(await run(get, response(2, 0), response(1, 0, Uint8Array.of(0)), response(1, 0, Uint8Array.of(1))), "ok null");
  assert.match(await run(asks(({ store }) => store.get("k"), ["Navigator"])), /^not_sent: .*OriginKvStore, which store_get needs/);
  assert.match(
    await run(
      asks(async ({ store }) => {
        for (let i = 0; i < 64; i++) void store.set(`k${i}`, "v");
        await store.get("one more");
      }),
    ),
    /^too_many: /,
  );
});

test("a request nobody waits for may fail, and the page goes on", async () => {
  const w = world({
    route: "/",
    capabilities: ["OriginKvStore"],
    start: () => 0,
    render: (n: number) => box({}, text(String(n), { key: "n" }), button({ key: "go", clickable: true }, text("Go"))),
    on: {
      click: {
        go: (n: number, _: unknown, ctx: HandlerContext<number>) => {
          void ctx.store.set("a", "b");
          void ctx.navigate("/no");
          return n + 1;
        },
      },
    },
  });
  const unhandled: unknown[] = [];
  const hear = (e: unknown) => unhandled.push(e);
  process.on("unhandledRejection", hear);
  try {
    const c = await w.client().load("/");
    await c.click("go");
    assert.equal(c.requests.length, 1);
    await c.post(response(1, 1, utf8("full")));
    await c.click("go");
    // The page goes while a request waits.
    w.site.close();
    await new Promise((r) => setImmediate(r));
    await new Promise((r) => setImmediate(r));
    assert.equal(c.text("n"), "2");
  } finally {
    process.off("unhandledRejection", hear);
  }
  assert.deepEqual(unhandled, []);
});

test("a page's `opened` runs once, when a browser has it, and its token says so", async () => {
  let opened = 0;
  const page = livePage({
    route: "/",
    capabilities: ["OriginKvStore"],
    start: () => "nothing yet",
    render: (s: string) => box({}, text(s, { key: "said" })),
    opened: async (_, ctx) => {
      opened += 1;
      return (await ctx.store.get("draft")) ?? "none";
    },
  });
  const w = world(page);
  // Neither a frame-only stream nor HTML opens it.
  for (const headers of [{ host: HOST, accept: "application/x-rweb-frame", "x-rweb-mode": "frame" }, { host: HOST, accept: "text/html" }]) {
    await direct(w.site)({ method: "GET", path: "/", headers });
  }
  assert.equal(opened, 0);
  const c = await w.client().load("/");
  assert.equal(opened, 1);
  assert.equal(c.busy, true);
  assert.equal(await c.post(), "quiet");
  assert.equal(await c.post(response(1, 0, Uint8Array.of(1, ...utf8("kept")))), "quiet");
  assert.equal(c.text("said"), "kept");
});

test("a retry and a resync get the whole page and every request that waits, and apply nothing", async () => {
  const w = world(
    livePage({
      route: "/",
      capabilities: ["OriginKvStore"],
      start: () => 0,
      render: (n: number) => box({}, text(String(n), { key: "n" }), button({ key: "add", clickable: true }, text("Add")), button({ key: "ask", clickable: true }, text("Ask"))),
      on: {
        click: {
          add: (n) => n + 1,
          ask: async (n, _, ctx) => n + ((await ctx.store.get("k")) === undefined ? 10 : 0),
        },
      },
    }),
  );
  const c = await w.client().load("/");
  await c.click("add");
  await c.click("ask");
  assert.deepEqual(c.requests.map((r) => r.number), [1]);
  // The same number again: its body is not even read.
  for (const body of [events(event.click(c.id("add"))), Uint8Array.of(0xff)]) {
    const again = await c.send(c.request(2, body));
    assert.equal(again.status, 200);
    assert.equal(c.take(again.body), "quiet");
    assert.equal(c.text("n"), "1");
  }
  assert.deepEqual(c.batches, ["patch", "snapshot", "snapshot"]);
  assert.deepEqual(c.requests.map((r) => r.number), [1, 1, 1]);
  assert.equal(await c.post(RESYNC), "quiet");
  assert.deepEqual(c.batches.slice(3), ["snapshot"]);
  assert.deepEqual(c.requests.map((r) => r.number), [1, 1, 1, 1]);
  await c.post(response(1, 0, Uint8Array.of(0)));
  assert.equal(c.text("n"), "11");
});

test("what a handler does after its page ended goes nowhere", async () => {
  const g = gate();
  const said: unknown[] = [];
  let kept: HandlerContext<number> | undefined;
  const w = world(
    livePage({
      route: "/",
      capabilities: ["Navigator"],
      start: () => 0,
      render: (n: number) => button({ key: "go", clickable: true }, text(String(n))),
      on: {
        click: {
          go: async (n, _, ctx) => {
            kept = ctx;
            await g.opened;
            ctx.show(5);
            ctx.log("late");
            said.push(ctx.signal.aborted, await ctx.navigate("/x").catch((e: RequestError) => e.failure));
            throw new Error("too late to matter");
          },
        },
      },
    }),
  );
  const c = await w.client().load("/");
  c.seq = 1;
  const a = await w.site.answer(siteRequest(c.request(1, events(event.click(c.id("go"))))));
  const rest = a.stream!.next();
  w.site.close();
  assert.equal(await rest, undefined);
  g.open();
  await g.opened;
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(said, [true, "page_ended"]);
  assert.deepEqual(w.logged, []);
  assert.ok(kept !== undefined);
});

test("log lines go down after the batch, no more than a browser keeps", async () => {
  const w = world(
    livePage({
      route: "/",
      start: () => 0,
      render: (n: number) => button({ key: "go", clickable: true }, text(String(n))),
      on: {
        click: {
          go: (n, _, ctx) => {
            for (let i = 0; i < 100; i++) ctx.log(`line ${i}`);
            return n + 1;
          },
        },
      },
    }),
  );
  const c = await w.client().load("/");
  await c.click("go");
  assert.equal(c.logs.length, 64);
  assert.equal(c.logs[0], "line 0");
  assert.equal(c.logs[63], "(37 more lines were not kept)");
});

test("a page that cannot be loaded says why in every representation, and none is opened", async () => {
  const w = world(
    livePage({
      route: "/{what}",
      start: ({ param }): number => {
        switch (param("what")) {
          case "missing":
            throw new LoadError(404, "there is no order 9");
          case "refused":
            throw new Refusal("sign in first");
          case "thrown":
            throw new Error("the start's secret");
          default:
            return 0;
        }
      },
      render: (): Desc => {
        throw new Error("the render's secret");
      },
    }),
  );
  const get = (path: string, accept: string, more: Record<string, string> = {}) => direct(w.site)({ method: "GET", path, headers: { host: HOST, accept, ...more } });
  for (const [path, status, message] of [
    ["/missing", 404, "there is no order 9"],
    ["/refused", 403, "sign in first"],
    ["/thrown", 500, "the page failed on its server"],
    ["/drawn", 500, "the page failed on its server"],
  ] as const) {
    const full = await get(path, "application/x-rweb-frame");
    assert.equal(full.status, 200);
    assert.equal(full.headers["cache-control"], "no-store");
    const { frames } = decodeStream(full.body);
    assert.deepEqual(frames.map((f) => f.kind), [0x01, 0x7f], path);
    const p = frames[1]!.payload;
    assert.deepEqual([p[0]! | (p[1]! << 8), new TextDecoder().decode(p.subarray(2))], [status, message]);
    if (path === "/drawn") continue;
    const only = decodeStream((await get(path, "application/x-rweb-frame", { "x-rweb-mode": "frame" })).body);
    assert.equal(only.flags, 0x10);
    assert.deepEqual(only.frames.map((f) => f.kind), [0x01, 0x7f], path);
    const html = await get(path, "text/html");
    assert.equal(html.status, status);
    assert.ok(new TextDecoder().decode(html.body).includes(`<p>${message}</p>`), path);
    assert.equal((await get(path, "text/markdown")).status, status);
  }
  // A page whose render fails has no first frame; that is no failure of the others.
  assert.equal((await get("/drawn", "text/html")).status, 200);
  assert.equal(w.site.openPages, 0);
  assert.ok(w.logged.some((l) => l.includes("the start's secret")) && w.logged.some((l) => l.includes("the render's secret")));
});

test("a live page's other representations are its first frame, and make no instance", async () => {
  const w = world(counter);
  const send = direct(w.site);
  const html = await send({ method: "GET", path: "/", headers: { host: HOST, accept: "text/html" } });
  assert.match(new TextDecoder().decode(html.body), /<main>\n<div [^>]*>/);
  const only = decodeStream((await send({ method: "GET", path: "/", headers: { host: HOST, accept: "application/x-rweb-frame", "x-rweb-mode": "frame" } })).body);
  assert.deepEqual([only.flags, only.frames.map((f) => f.kind)], [0x10, [0x01, 0x42]]);
  const head = await w.site.answer({ method: "HEAD", path: "/", headers: new Map([["accept", ["application/x-rweb-frame"]]]) });
  assert.deepEqual([head.status, head.body.length], [200, 0]);
  assert.equal(w.site.openPages, 0);

});
