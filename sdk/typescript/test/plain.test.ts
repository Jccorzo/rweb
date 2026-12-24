// A stream of plain frames (`docs/PROTOCOL.md`, section 4.11): the rows every implementation
// shares, and a site's answers to a client that asks for one.

import assert from "node:assert/strict";
import * as fs from "node:fs";
import { test } from "node:test";
import * as zlib from "node:zlib";

import { box, button, text } from "../src/elements.js";
import { FLAGS, FrameWriter, KIND } from "../src/frames.js";
import { livePage } from "../src/live.js";
import { askedLevel, askedScene, negotiate, plainFrames, takesCoding, VARY_PAGE } from "../src/protocol.js";
import type { Answer } from "../src/request.js";
import { Site } from "../src/site.js";
import { toHex } from "../src/wire.js";
import { nativeZstdAvailable } from "../src/zstd.js";
import { decodeStream } from "./client.js";
import { FRAME_ROWS } from "./paths.js";

const rows = JSON.parse(fs.readFileSync(FRAME_ROWS, "utf8")) as {
  accept: { accept: string | null; gets: string | null; frames: string; level?: number; scene?: number }[];
  streams: { name: string; flags: number; frames: Record<string, unknown>[]; bytes: string }[];
};

test("the shared rows: what an Accept header asks for", () => {
  assert.ok(rows.accept.length > 0);
  for (const { accept, gets, frames, level, scene } of rows.accept) {
    assert.equal(negotiate(accept ?? undefined) ?? null, gets, String(accept));
    assert.equal(plainFrames(accept ?? undefined) ? "plain" : "zstd", frames, String(accept));
    assert.equal(askedLevel(accept ?? undefined), level, String(accept));
    assert.equal(askedScene(accept ?? undefined), scene, String(accept));
  }
});

test("the shared rows: streams are written as they say", () => {
  let written = 0;
  for (const { name, flags, frames, bytes } of rows.streams) {
    // Document values, and scenes in the encoding of one SDK, are frames this package has none of.
    if (frames.some((f) => /^(DOCUMENT|SCENE)(_ZSTD)?$/.test(f["kind"] as string))) continue;
    const w = new FrameWriter((flags & FLAGS.FRAME_ONLY) !== 0, (flags & FLAGS.PAGE_DATA) !== 0);
    for (const f of frames) {
      const payload = () => new Uint8Array(Buffer.from(f["payload"] as string, "hex"));
      if (f["kind"] === "ROUTE_HEADER") w.routeHeader(f["target"] as string, f["capabilities"] as number);
      else if (f["kind"] === "FIRST_FRAME") w.firstFrame(payload(), "plain");
      // A row's compressed payload is a zstd frame of one raw block: its last bytes are the content.
      else if (f["kind"] === "FIRST_FRAME_ZSTD") w.firstFrame(payload().slice(-(f["uncompressed"] as number)), "raw");
      else if (f["kind"] === "CONTENT") w.content(payload(), "plain");
      else if (f["kind"] === "CONTENT_ZSTD") w.content(payload().slice(-(f["uncompressed"] as number)), "raw");
      else if (f["kind"] === "CONTENT_END") w.contentEnd();
      else if (f["kind"] === "SCENE_DESC") w.scene(payload(), "plain");
      else if (f["kind"] === "SCENE_DESC_ZSTD") w.scene(payload().slice(-(f["uncompressed"] as number)), "raw");
      else if (f["kind"] === "SERVER_PAGE") w.serverPage(f["token"] as string, f["busy"] as boolean);
      else if (f["kind"] === "SERVER_ERROR") w.serverError(f["status"] as number, f["message"] as string);
      else assert.fail(`a frame of kind ${String(f["kind"])}`);
    }
    assert.equal(toHex(w.finish()), bytes, name);
    written++;
  }
  assert.ok(written > 0);
});

test("a content coding is taken when it is listed, or anything is, and not at quality zero", () => {
  const cases: [string[], boolean][] = [
    [[], false],
    [["gzip, deflate, br, zstd"], true],
    [["gzip"], false],
    [["ZSTD ; q=0.1"], true],
    [["gzip", "zstd"], true],
    [["zstd;q=0"], false],
    [["zstd; Q=0.000, *"], false],
    [["*"], true],
    [["*;q=0"], false],
    [["zstandard"], false],
  ];
  for (const [lines, want] of cases) assert.equal(takesCoding(lines, "zstd"), want, lines.join(" | "));
});

const PLAIN = "application/x-rweb-frame;frames=plain";
const FRAME = "application/x-rweb-frame";

const site = new Site(
  [
    { route: "/still/{n}", render: (c) => box({ key: "still" }, text(`Still ${c.raw("n")}. `.repeat(50))) },
    livePage({ route: "/live", start: () => ({ n: 0 }), render: ({ n }) => box({}, text(String(n)), button({ key: "add", clickable: true }, text("Add"))) }),
    { route: "/broken", render: () => { throw new Error("boom"); } },
  ],
  { log: () => {} },
);

/** `zstd: "raw"`: a site whose compressed frames these tests can open on any Node. */
const raw = new Site([{ route: "/still/{n}", render: (c) => box({ key: "still" }, text(`Still ${c.raw("n")}. `.repeat(50))) }], { zstd: "raw" });

function ask(of: Site, path: string, headers: Record<string, string>, method = "GET"): Promise<Answer> {
  return of.answer({ method, path, headers: new Map(Object.entries({ host: "shop.test", ...headers }).map(([k, v]) => [k, [v]])) });
}

function header(a: Answer, name: string): string | undefined {
  return a.headers.find(([k]) => k === name)?.[1];
}

/** The stream in `a`, its content coding undone. */
function stream(a: Answer): Uint8Array {
  const coding = header(a, "content-encoding");
  if (coding === undefined) return a.body;
  if (coding === "gzip") return new Uint8Array(zlib.gunzipSync(a.body));
  assert.equal(coding, "zstd");
  return new Uint8Array((zlib as unknown as { zstdDecompressSync(b: Uint8Array): Uint8Array }).zstdDecompressSync(a.body));
}

test("a client that asks for plain frames gets the same first frame uncompressed", async () => {
  for (const mode of ["full", "frame"]) {
    const compressed = decodeStream((await ask(raw, "/still/1", { accept: FRAME, "x-rweb-mode": mode })).body);
    const a = await ask(raw, "/still/1", { accept: PLAIN, "x-rweb-mode": mode });
    const plain = decodeStream(a.body);
    assert.deepEqual(plain.flags, compressed.flags);
    assert.deepEqual(plain.frames.map((f) => f.kind), [KIND.ROUTE_HEADER, KIND.FIRST_FRAME]);
    assert.deepEqual(plain.frames.map((f) => f.payload), compressed.frames.map((f) => f.payload));
    assert.equal(header(a, "vary"), `${VARY_PAGE}, Accept-Encoding`);
    assert.equal(header(a, "content-encoding"), undefined);
  }
  // What a client that does not ask gets is not coded, whatever codings it takes.
  const a = await ask(raw, "/still/1", { accept: FRAME, "accept-encoding": "gzip, zstd" });
  assert.equal(header(a, "content-encoding"), undefined);
  assert.equal(header(a, "vary"), VARY_PAGE);
});

test("what compresses a plain stream is the answer's content coding, one the client takes", async () => {
  const best = nativeZstdAvailable() ? "zstd" : "gzip";
  const cases: [Site, string | undefined, string | undefined][] = [
    [site, undefined, undefined],
    [site, "br", undefined],
    [site, "gzip;q=0, zstd;q=0", undefined],
    [site, "gzip, deflate, br, zstd", best],
    [site, "gzip, deflate, br", "gzip"],
    [site, "zstd", nativeZstdAvailable() ? "zstd" : undefined],
    // A site told not to use Node's zstd does not use it here either.
    [raw, "gzip, zstd", "gzip"],
  ];
  const want = toHex((await ask(site, "/still/1", { accept: PLAIN })).body);
  for (const [of, codings, coding] of cases) {
    const headers = { accept: PLAIN, ...(codings === undefined ? {} : { "accept-encoding": codings }) };
    const a = await ask(of, "/still/1", headers);
    assert.equal(header(a, "content-encoding"), coding, codings);
    assert.equal(toHex(stream(a)), want, codings);
    if (coding !== undefined) assert.ok(a.body.length < want.length / 4, "it is smaller");
    const head = await ask(of, "/still/1", headers, "HEAD");
    assert.deepEqual(head.headers, a.headers, codings);
    assert.equal(head.body.length, 0);
  }
});

test("a live page is opened by a plain stream as by any: one instance, its token last", async () => {
  const a = await ask(site, "/live", { accept: PLAIN, "accept-encoding": "gzip" });
  assert.equal(site.openPages, 1);
  assert.equal(header(a, "cache-control"), "no-store");
  assert.equal(header(a, "content-encoding"), "gzip");
  assert.deepEqual(decodeStream(stream(a)).frames.map((f) => f.kind), [KIND.ROUTE_HEADER, KIND.FIRST_FRAME, KIND.SERVER_PAGE]);
  a.undelivered?.();
  assert.equal(site.openPages, 0, "one that never arrived is not kept");
});

test("a page that cannot render has no first frame in a plain stream either", async () => {
  const a = await ask(site, "/broken", { accept: PLAIN });
  assert.deepEqual(decodeStream(a.body).frames.map((f) => f.kind), [KIND.ROUTE_HEADER]);
});
