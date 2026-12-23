// The events path: every check of a request that drives a page, in the protocol's order, and
// that a request that fails one changes nothing.

import assert from "node:assert/strict";
import { test } from "node:test";

import { box, button, form, text, text_area } from "../src/elements.js";
import { sameHost, sequenceNumber, takenCount } from "../src/exchange.js";
import { DEFAULT_LIMITS } from "../src/limits.js";
import { livePage } from "../src/live.js";
import { Site } from "../src/site.js";
import { Client, direct, event, events, HOST, ORIGIN, siteRequest } from "./client.js";

const page = livePage({
  route: "/",
  start: () => 0,
  render: (n: number) => box({}, text(String(n), { key: "n" }), button({ key: "add", clickable: true }, text("Add"))),
  on: { click: { add: (n) => n + 1 } },
});

function open() {
  const site = new Site([page], { zstd: "raw", log: () => {} });
  return { site, client: new Client(direct(site)) };
}

test("a number is 1 to 4294967295 in decimal, one way", () => {
  assert.equal(sequenceNumber("1"), 1);
  assert.equal(sequenceNumber("4294967295"), 4294967295);
  for (const bad of [undefined, null, "", "0", "01", "+1", "-1", "1.0", "1e3", " 1", "1 ", "4294967296", "99999999999", "0x1", "١"]) assert.equal(sequenceNumber(bad), undefined, String(bad));
});

test("a count is a number, or 0", () => {
  assert.equal(takenCount("0"), 0);
  assert.equal(takenCount("4294967295"), 4294967295);
  for (const bad of [undefined, null, "", "00", "01", "-0", "+0", "0.0", "4294967296"]) assert.equal(takenCount(bad), undefined, String(bad));
});

test("an origin is the request's own host, ports by their defaults", () => {
  for (const [origin, host] of [
    ["http://shop.test", "shop.test"],
    ["http://shop.test", "shop.test:80"],
    ["https://shop.test:443", "shop.test"],
    ["https://Shop.Test", "shop.TEST:443"],
    ["http://127.0.0.1:8080", "127.0.0.1:8080"],
    ["http://[::1]:8080", "[::1]:8080"],
  ] as const) {
    assert.ok(sameHost(origin, host), `${origin} ${host}`);
  }
  for (const [origin, host] of [
    ["null", "shop.test"],
    ["", ""],
    ["https://shop.test", "shop.test:80"],
    ["http://shop.test:8080", "shop.test"],
    ["http://shop.test.evil.test", "shop.test"],
    ["http://evil.test/shop.test", "shop.test"],
    ["http://shop.test@evil.test", "evil.test"],
    ["http://shop.test/", "shop.test"],
    ["ftp://shop.test", "shop.test"],
    ["http://shop.test, http://evil.test", "shop.test"],
    ["http://shop.test", "shop.test, evil.test"],
    ["http://shop.test:", "shop.test"],
  ] as const) {
    assert.ok(!sameHost(origin, host), `${origin} ${host}`);
  }
});

test("each check of an events request answers in its order, and changes nothing", async () => {
  const { site, client: c } = open();
  await c.load("/");
  await c.click("add");
  const body = events(event.click(c.id("add")));
  const good: Record<string, string> = c.eventHeaders(2);
  // Everything wrong at once, put right one by one: each step fails the next check.
  const steps: [string, Record<string, string | undefined>, number][] = [
    ["no token", {}, 403],
    ["a token of another form", { "x-rweb-page": "not a token" }, 403],
    ["no origin", { "x-rweb-page": "A".repeat(43) }, 403],
    ["another origin", { origin: "http://evil.test" }, 403],
    ["no origin of its own", { origin: "null" }, 403],
    ["another site's page", { origin: ORIGIN, "sec-fetch-site": "cross-site" }, 403],
    ["another origin of the site", { "sec-fetch-site": "same-site" }, 403],
    ["no number", { "sec-fetch-site": "same-origin" }, 400],
    ["a bad number", { "x-rweb-seq": "01" }, 400],
    ["no type", { "x-rweb-seq": "1" }, 415],
    ["another type", { "content-type": "application/json" }, 415],
    ["no such page", { "content-type": "Application/X-Rweb-Input; v=1" }, 410],
    ["an older number", { "x-rweb-page": c.token, "x-rweb-seq": "0" }, 400],
  ];
  const headers: Record<string, string> = { host: HOST };
  for (const [name, more, status] of steps) {
    Object.assign(headers, more);
    const a = await c.send({ method: "POST", path: "/_rweb/page", headers, body });
    assert.equal(a.status, status, name);
    assert.equal(a.headers["content-type"], "text/plain; charset=utf-8", name);
    assert.ok(!new TextDecoder().decode(a.body).includes(headers["x-rweb-page"] ?? "\0"), name);
  }
  // The rest needs a page that is there.
  const post = (more: Record<string, string>, b = body) => c.send({ method: "POST", path: "/_rweb/page", headers: { ...good, ...more }, body: b });
  assert.equal((await post({ "x-rweb-seq": "2", host: "other.test", origin: "http://other.test" })).status, 403);
  assert.equal(site.openPages, 1);
  // Nothing was applied.
  assert.equal(await c.post(), "quiet");
  assert.equal(await c.post(), "quiet");
  assert.equal(c.text("n"), "1");
  assert.equal((await post({ "x-rweb-seq": "2" })).status, 409);
  for (const method of ["GET", "HEAD", "PUT", "OPTIONS"]) {
    const a = await c.send({ method, path: "/_rweb/page", headers: {} });
    assert.deepEqual([a.status, a.headers["allow"]], [405, "POST"], method);
  }
});

test("each check of a held request answers in its order, and changes nothing", async () => {
  const { site, client: c } = open();
  await c.load("/");
  await c.click("add");
  const steps: [string, Record<string, string | undefined>, number][] = [
    ["no token", { "x-rweb-wait": "0" }, 403],
    ["another origin", { "x-rweb-page": "A".repeat(43), origin: "http://evil.test" }, 403],
    ["a bad number", { origin: ORIGIN }, 400],
    ["no count", { "x-rweb-wait": "1" }, 400],
    ["a bad count", { "x-rweb-taken": "01" }, 400],
    ["an events request's number too", { "x-rweb-taken": "1", "x-rweb-seq": "2" }, 400],
  ];
  const headers: Record<string, string> = { host: HOST };
  const send = (h: Record<string, string>) => c.send({ method: "POST", path: "/_rweb/page", headers: h });
  for (const [name, more, status] of steps) {
    Object.assign(headers, more);
    assert.equal((await send(headers)).status, status, name);
  }
  delete headers["x-rweb-seq"];
  assert.equal((await send(headers)).status, 410);
  Object.assign(headers, { "x-rweb-page": c.token });
  assert.equal((await send({ ...headers, host: "other.test", origin: "http://other.test" })).status, 403);
  for (const name of ["x-rweb-wait", "x-rweb-taken"]) {
    const req = siteRequest({ method: "POST", path: "/_rweb/page", headers });
    const value = req.headers.get(name)![0]!;
    const twice = await site.answer({ ...req, headers: new Map([...req.headers, [name, [value, value]]]) });
    assert.equal(twice.status, 400, name);
  }
  assert.equal(site.openPages, 1);
  assert.equal(await c.post(), "quiet");
  assert.equal(c.text("n"), "1");
});

test("an events request with a malformed count is not applied", async () => {
  const { client: c } = open();
  await c.load("/");
  const body = events(event.click(c.id("add")));
  for (const bad of ["", "00", "-1", "one"]) assert.equal((await c.send(c.request(1, body, { "x-rweb-taken": bad }))).status, 400, bad);
  assert.equal(await c.click("add"), "quiet");
  assert.equal(c.text("n"), "1");
});

test("a header sent twice is not one", async () => {
  const { site, client: c } = open();
  await c.load("/");
  for (const [name, status] of [["x-rweb-page", 403], ["origin", 403], ["host", 403], ["sec-fetch-site", 403], ["x-rweb-seq", 400], ["content-type", 415]] as const) {
    const req = siteRequest(c.request(1, undefined, { "sec-fetch-site": "same-origin" }));
    const value = req.headers.get(name)![0]!;
    const a = await site.answer({ ...req, headers: new Map([...req.headers, [name, [value, value]]]) });
    assert.equal(a.status, status, name);
  }
  assert.equal(await c.post(), "quiet");
});

test("a body that did not arrive whole is not applied, and one over the bound ends the page", async () => {
  const { site, client: c } = open();
  await c.load("/");
  const cut = await site.answer({ ...siteRequest(c.request(1)), body: async () => "cut" });
  assert.equal(cut.status, 400);
  assert.equal(await c.click("add"), "quiet");
  assert.equal(c.text("n"), "1");
  const over = await site.answer(siteRequest(c.request(2, new Uint8Array((1 << 20) + 65))));
  assert.equal(over.status, 200);
  assert.deepEqual(c.take(over.body), { why: 2, message: "the request is over the limit of 1048640 bytes" });
  assert.equal((await c.send(c.request(3))).status, 410);
});

test("a site that drives no page checks a request and knows no token", async () => {
  const site = new Site([{ route: "/", render: () => box({}, text("still")) }], { zstd: "raw", log: () => {} });
  const headers = { host: HOST, origin: ORIGIN, "x-rweb-page": "A".repeat(43), "x-rweb-seq": "1", "content-type": "application/x-rweb-input" };
  const post = async (more: Record<string, string>, body = new Uint8Array()) => (await direct(site)({ method: "POST", path: "/_rweb/page", headers: { ...headers, ...more }, body })).status;
  assert.equal(await post({ "x-rweb-page": "" }), 403);
  assert.equal(await post({ origin: "http://evil.test" }), 403);
  assert.equal(await post({ "x-rweb-leave": "yes" }), 400);
  assert.equal(await post({ "x-rweb-seq": "" }), 400);
  assert.equal(await post({ "content-type": "text/plain" }), 415);
  assert.equal(await post({ "x-rweb-leave": "1" }), 410);
  assert.equal(await post({}), 410);
  assert.equal(await post({}, new Uint8Array((1 << 20) + 65)), 410);
  assert.equal((await direct(site)({ method: "GET", path: "/_rweb/page", headers })).status, 405);
});

test("the largest form a browser submits is taken, and one byte more ends the page", async () => {
  const names = Array.from({ length: 17 }, (_, i) => `n${i}`);
  const site = new Site(
    [
      livePage({
        route: "/",
        start: () => 0,
        render: (n: number) => box({}, text(String(n), { key: "n" }), form({ key: "f" }, ...names.map((name) => text_area("", { key: name, name })), button({ submits: true }, text("Send")))),
        on: { submit: { f: (_, e) => names.reduce((n, name) => n + e.text(name).length, 0) } },
      }),
    ],
    { zstd: "raw", log: () => {} },
  );
  const { maxInputBytes, maxSubmitBytes } = DEFAULT_LIMITS;
  // A submit whose payload is `bytes` long: every field full but the last, which holds the rest.
  const submit = (c: Client, bytes: number) => {
    const make = (last: number) =>
      event.submit(
        c.id("f"),
        names.map((name, i) => ({ node: c.id(name), name, edits: 1, state: { text: "x".repeat(i < 15 ? maxInputBytes : i === 15 ? last : 0) } })),
      );
    // Its own tag and length come to four bytes at this size.
    const e = make(maxInputBytes / 2 + bytes + 4 - make(maxInputBytes / 2).length);
    assert.equal(e.length, bytes + 4);
    return events(e);
  };
  const c = await new Client(direct(site)).load("/");
  assert.equal(await c.post(submit(c, maxSubmitBytes)), "quiet");
  assert.ok(Number(c.text("n")) > 15 * maxInputBytes);
  const end = await c.post(submit(c, maxSubmitBytes + 1));
  assert.ok(typeof end === "object" && end.why === 2, JSON.stringify(end));
});

test("the body of a request that fails a check before it is never read", async () => {
  const { site, client: c } = open();
  await c.load("/");
  const unread = async (): Promise<never> => assert.fail("the body was read");
  for (const more of [{ origin: "http://evil.test" }, { "x-rweb-seq": "x" }, { "content-type": "text/plain" }, { "x-rweb-leave": "1" }]) {
    await site.answer({ ...siteRequest(c.request(1, undefined, more)), body: unread });
  }
});

test("a leave ends the page it names, by the same checks", async () => {
  const { site, client: c } = open();
  await c.load("/");
  const leave = (more: Record<string, string> = {}, method = "POST") => c.send({ method, path: "/_rweb/page", headers: { host: HOST, origin: ORIGIN, "x-rweb-page": c.token, "x-rweb-leave": "1", ...more } });
  assert.equal((await leave({ origin: "http://evil.test" })).status, 403);
  assert.equal((await leave({ "x-rweb-page": "" })).status, 403);
  assert.equal((await leave({ "x-rweb-leave": "yes" })).status, 400);
  assert.equal((await leave({ host: "other.test", origin: "http://other.test" })).status, 403);
  assert.equal((await leave({}, "GET")).status, 405);
  assert.equal(site.openPages, 1);
  const gone = await leave();
  assert.deepEqual([gone.status, gone.body.length], [204, 0]);
  assert.equal(site.openPages, 0);
  assert.equal((await leave()).status, 410);
  assert.equal((await c.send(c.request(1))).status, 410);
});

test("a full table refuses the load in the stream", async () => {
  const site = new Site([page], { zstd: "raw", log: () => {}, pageLimits: { maxInstances: 0 } });
  const a = await direct(site)({ method: "GET", path: "/", headers: { host: HOST, accept: "application/x-rweb-frame" } });
  assert.equal(a.status, 200);
  // Stream header, route header, then the error: 0x7f, and 503 in the payload's first two bytes.
  const at = 6 + 9 + 4 + 1 + 4;
  assert.equal(a.body[at], 0x7f);
  assert.equal(a.body[at + 9]! | (a.body[at + 10]! << 8), 503);
});
