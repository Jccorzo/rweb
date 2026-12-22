// A site's answers: negotiation, the request mode, route patterns and their values, and each
// answer's status, headers and body, as the protocol gives them.

import assert from "node:assert/strict";
import { test } from "node:test";

import { box, px, text } from "../src/elements.js";
import { SiteError } from "../src/errors.js";
import { stylesheet } from "../src/html.js";
import { negotiate, requestMode, VARY_PAGE } from "../src/protocol.js";
import { compareSpecificity, percentDecode, RoutePattern } from "../src/routes.js";
import type { Answer } from "../src/request.js";
import { Site } from "../src/site.js";
import { safeUrl } from "../src/url.js";
import { toHex } from "../src/wire.js";

test("negotiation follows specificity and quality", () => {
  const cases: [string | undefined, string | undefined][] = [
    ["text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8", "html"],
    ["application/x-rweb-frame", "frame"],
    ["text/markdown", "markdown"],
    ["*/*", "html"],
    ["text/markdown, */*", "markdown"],
    ["text/markdown, text/html", "html"],
    [undefined, "html"],
    ["text/markdown;q=0.5, text/html", "html"],
    ["text/*, text/html;q=0", "markdown"],
    ["application/json", undefined],
    ["text/html;q=2, text/markdown;q=0.1", "markdown"],
    ["Text/Markdown; charset=utf-8", "markdown"],
    ["text/html;q=0., text/markdown;q=0.5", "markdown"],
    ["text/html;q=1.000", "html"],
    ["text/html;q=0.1234", undefined],
    // Of equally specific ranges, the last counts.
    ["text/html;q=0.1, text/markdown;q=0.5, text/html;q=0.9", "html"],
    ["text/html;q=0.9, text/markdown;q=0.5, text/html;q=0.1", "markdown"],
    ["", undefined],
    ["*/html", undefined],
  ];
  for (const [accept, want] of cases) assert.equal(negotiate(accept), want, String(accept));
});

test("the request mode", () => {
  assert.equal(requestMode(undefined), "full");
  assert.equal(requestMode(" full "), "full");
  assert.equal(requestMode("frame"), "frame");
  assert.equal(requestMode("code"), undefined);
  assert.equal(requestMode(""), undefined);
});

test("route patterns are checked, matched exactly and ordered most specific first", () => {
  for (const bad of ["", "a", "/a/", "//", "/_rweb/x", "/_rweb", "/{a}{b}", "/a{b}", "/{_}", "/{1a}", "/{a}/{a}", "/{*a}/b", "/a b", "/é"]) {
    assert.throws(() => RoutePattern.parse(bad), SiteError, bad);
  }
  const p = RoutePattern.parse("/hello/{name}");
  assert.deepEqual(p.match("/hello/J%C3%BCrg"), new Map([["name", "J%C3%BCrg"]]));
  assert.equal(p.match("/hello/"), undefined);
  assert.equal(p.match("/hello/a/"), undefined);
  assert.equal(p.match("/hello"), undefined);
  assert.equal(p.match("/Hello/a"), undefined);
  const all = RoutePattern.parse("/files/{*path}");
  assert.deepEqual(all.match("/files/a/b"), new Map([["path", "a/b"]]));
  assert.equal(all.match("/files/a//b"), undefined);
  assert.deepEqual(RoutePattern.parse("/").match("/"), new Map());
  const sorted = ["/{*all}", "/a/{x}", "/{x}/b", "/a/b", "/a"].map((s) => RoutePattern.parse(s)).sort(compareSpecificity);
  assert.deepEqual(sorted.map((s) => s.source), ["/a", "/a/b", "/a/{x}", "/{x}/b", "/{*all}"]);
});

test("route values decode strictly", () => {
  assert.deepEqual(percentDecode("J%C3%BCrg"), { ok: true, value: "Jürg" });
  assert.deepEqual(percentDecode("%EF%BB%BFa"), { ok: true, value: "\ufeffa" });
  for (const bad of ["%", "%4", "%zz", "%+f", "%-1"]) assert.deepEqual(percentDecode(bad), { ok: false, problem: "bad_escape" }, bad);
  assert.deepEqual(percentDecode("%C3"), { ok: false, problem: "not_utf8" });
  assert.deepEqual(percentDecode("%ED%A0%80"), { ok: false, problem: "not_utf8" });
  assert.deepEqual(percentDecode("a".repeat(10), 9), { ok: false, problem: "too_long" });
});

test("safe URLs", () => {
  assert.equal(safeUrl("/a b/\"x\"<é>"), "/ab/%22x%22%3C%C3%A9%3E");
  assert.equal(safeUrl("java\tscript:alert(1)"), undefined);
  assert.equal(safeUrl("HTTPS://x.test/a"), "HTTPS://x.test/a");
  assert.equal(safeUrl("/a:b"), "/a:b");
});

// ---- answers ----------------------------------------------------------------------------

const logged: string[] = [];
const site = new Site(
  [
    { route: "/hello/{name}", render: (c) => box({ key: "hello", flow: "column", gap: px(8) }, text(`Hello, ${c.raw("name")}`)) },
    { route: "/hello/world", render: () => text("the literal route") },
    { route: "/broken", render: () => { throw new Error("boom"); } },
  ],
  { log: (m) => logged.push(m) },
);

function get(path: string, headers: Record<string, string | string[]> = {}, method = "GET"): Promise<Answer> {
  const h = new Map<string, string[]>();
  for (const [k, v] of Object.entries(headers)) h.set(k, Array.isArray(v) ? v : [v]);
  return site.answer({ method, path, headers: h });
}

function header(a: Answer, name: string): string | undefined {
  return a.headers.find(([k]) => k === name)?.[1];
}

const FRAME = { accept: "application/x-rweb-frame" };
const utf8 = new TextDecoder();

test("an ordinary browser gets the page as HTML with its first frame in <main>", async () => {
  const a = await get("/hello/Ada", { accept: "text/html" });
  assert.equal(a.status, 200);
  assert.equal(header(a, "content-type"), "text/html; charset=utf-8");
  assert.equal(header(a, "vary"), VARY_PAGE);
  const html = utf8.decode(a.body);
  assert.ok(html.startsWith('<!DOCTYPE html>\n<html lang="en">\n<head>\n'), html);
  assert.match(html, /<title>\/hello\/Ada<\/title>/);
  assert.ok(html.includes(`<style>\n${stylesheet()}</style>\n</head>\n`), html);
  assert.match(html, /<main>\n<div data-rweb-node="1" class="rweb-box" style="display:flex;flex-direction:column;gap:8px;" data-rweb-id="hello">Hello, Ada<\/div>\n<\/main>\n<\/body>\n<\/html>\n$/);
});

test("a client that runs pages gets the route header and the first frame", async () => {
  const full = await get("/hello/Ada", FRAME);
  assert.equal(full.status, 200);
  assert.equal(header(full, "content-type"), "application/x-rweb-frame");
  assert.equal(header(full, "vary"), VARY_PAGE);
  assert.equal(toHex(full.body.subarray(0, 6)), "525745420200");
  const ahead = await get("/hello/Ada", { ...FRAME, "x-rweb-mode": "frame", "x-rweb-purpose": "ahead" });
  assert.equal(toHex(ahead.body.subarray(0, 6)), "525745420210");
  const head = await get("/hello/Ada", FRAME, "HEAD");
  assert.equal(head.status, 200);
  assert.equal(head.body.length, 0);
});

test("the most specific route wins, and values are rendered as the path has them", async () => {
  assert.match(utf8.decode((await get("/hello/world")).body), /the literal route/);
  assert.match(utf8.decode((await get("/hello/J%C3%BCrg")).body), /Hello, J%C3%BCrg/);
});

test("failures answer in the negotiated representation", async () => {
  const notFound = await get("/nowhere");
  assert.equal(notFound.status, 404);
  assert.match(utf8.decode(notFound.body), /<title>Not Found<\/title>[\s\S]*<h1>Not Found<\/h1>\n<p>not found<\/p>/);
  assert.equal(utf8.decode((await get("/nowhere", { accept: "text/markdown" })).body), "# Not Found\n\nnot found\n");
  const frame = await get("/nowhere", FRAME);
  assert.equal(toHex(frame.body), errorHex(404, "not found"));
  const bad = await get("/hello/%C3", FRAME);
  assert.equal(bad.status, 400);
  assert.equal(toHex(bad.body), errorHex(400, "route parameter `name` is not valid percent-encoded UTF-8"));
  const post = await get("/hello/a", {}, "POST");
  assert.equal(post.status, 405);
  assert.equal(header(post, "allow"), "GET, HEAD");
  const no = await get("/hello/a", { accept: "image/png" });
  assert.equal(no.status, 406);
  assert.equal(header(no, "content-type"), "text/plain; charset=utf-8");
  assert.equal(header(no, "vary"), VARY_PAGE);
  const reserved = await get("/_rweb/anything");
  assert.equal(reserved.status, 404);
  assert.equal(utf8.decode(reserved.body), "not found\n");
  assert.equal(header(reserved, "vary"), undefined);
});

function errorHex(status: number, message: string): string {
  const m = new TextEncoder().encode(message);
  const len = (2 + m.length).toString(16).padStart(2, "0");
  return "525745420200" + "7f" + `${len}000000`.repeat(2) + (status & 0xff).toString(16).padStart(2, "0") + (status >> 8).toString(16).padStart(2, "0") + toHex(m);
}

test("bad protocol headers are 400 frame streams", async () => {
  const cases: [Record<string, string | string[]>, string][] = [
    [{ "x-rweb-mode": "code" }, "bad X-Rweb-Mode: x-rweb-mode must be `full` or `frame`"],
    [{ "x-rweb-mode": ["frame", "frame"] }, "X-Rweb-Mode must be one header of text"],
    [{ "x-rweb-mode": "fr\u00e9me" }, "X-Rweb-Mode must be one header of text"],
    [{ "x-rweb-purpose": "ahead" }, "X-Rweb-Purpose must be `ahead`, on a frame-only request"],
    [{ "x-rweb-mode": "frame", "x-rweb-purpose": "later" }, "X-Rweb-Purpose must be `ahead`, on a frame-only request"],
    [{ "x-rweb-guests": ["", ""] }, "X-Rweb-Guests must be one header of text"],
  ];
  for (const [h, message] of cases) {
    const a = await get("/hello/a", { ...FRAME, ...h });
    assert.equal(a.status, 400, message);
    assert.equal(toHex(a.body), errorHex(400, message), message);
  }
  // Read leniently: any text is fine.
  assert.equal((await get("/hello/a", { ...FRAME, "x-rweb-guests": "not hex, at all" })).status, 200);
  // Several Accept headers are one list; one that is not text leaves the request without one.
  assert.equal(header(await get("/hello/a", { accept: ["image/png", "text/markdown"] }), "content-type"), "text/markdown; charset=utf-8");
  assert.equal(header(await get("/hello/a", { accept: ["text/markdown", "\u00ff"] }), "content-type"), "text/html; charset=utf-8");
});

test("a fetch ahead can be declined", async () => {
  const declining = new Site([{ route: "/", render: () => text("x") }], { fetchAhead: "decline" });
  const a = await declining.answer({ method: "GET", path: "/", headers: new Map([["accept", [FRAME.accept]], ["x-rweb-mode", ["frame"]], ["x-rweb-purpose", ["ahead"]]]) });
  assert.equal(a.status, 503);
  assert.equal(header(a, "cache-control"), "no-store");
  assert.equal(header(a, "vary"), VARY_PAGE);
});

test("a page that cannot render is served without a first frame, logged once", async () => {
  logged.length = 0;
  const html = utf8.decode((await get("/broken")).body);
  assert.match(html, /<main>\n<article>\n<\/article>\n<\/main>\n/);
  const stream = await get("/broken", FRAME);
  assert.equal(stream.status, 200);
  // Stream header and route header only.
  assert.equal(stream.body.length, 6 + 9 + 4 + "/broken".length + 4);
  await get("/broken", FRAME);
  assert.equal(logged.length, 1, logged.join("\n"));
  assert.match(logged[0]!, /\/broken.*boom/);
});

test("a page without a document has empty Markdown", async () => {
  assert.equal(utf8.decode((await get("/hello/a", { accept: "text/markdown" })).body), "\n");
});

test("a site refuses bad routes and two pages on one", async () => {
  assert.throws(() => new Site([{ route: "/a/", render: () => text("") }]), SiteError);
  assert.throws(() => new Site([{ route: "/a", render: () => text("") }, { route: "/a", render: () => text("") }]), SiteError);
});
