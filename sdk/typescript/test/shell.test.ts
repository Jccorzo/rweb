// The wasm shell on a site (`docs/PROTOCOL.md`, sections 3.2 and 3.3): the rows every server
// shares, the answers to requests for its files, which pages load it, and what a site refuses to
// be given as one.

import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as http from "node:http";
import * as os from "node:os";
import * as path from "node:path";
import { test } from "node:test";
import * as zlib from "node:zlib";

import { blake3 } from "../src/blake3.js";
import { box, text } from "../src/elements.js";
import { SiteError } from "../src/errors.js";
import { pageHtml } from "../src/html.js";
import { livePage } from "../src/live.js";
import { serve } from "../src/node.js";
import type { Answer } from "../src/request.js";
import { MAX_SHELL_BYTES, ShellAssets } from "../src/shell.js";
import { Site } from "../src/site.js";
import { Tree } from "../src/tree.js";
import { toHex, utf8 } from "../src/wire.js";
import { nativeZstdAvailable } from "../src/zstd.js";
import { decodeOps } from "./client.js";
import { SHELL_ROWS } from "./paths.js";

const rows = JSON.parse(fs.readFileSync(SHELL_ROWS, "utf8")) as {
  hashes: { bytes: number; blake3: string }[];
  hash: string;
  files: { name: string; text: string; times: number; blake3: string; type: string; path: string }[];
  pages: { path: string; origin: string | null; route: string; capabilities: number; frame: string | null; html: string[] }[];
};

const files = rows.files.map(({ name, text: t, times }): [string, Uint8Array] => [name, utf8(t.repeat(times))]);
const assets = ShellAssets.fromFiles(files);

test("the shared rows: a hash", () => {
  assert.ok(rows.hashes.length > 0);
  for (const { bytes, blake3: want } of rows.hashes) {
    assert.equal(toHex(blake3(Uint8Array.from({ length: bytes }, (_, i) => i % 251))), want, `${bytes} bytes`);
  }
});

test("the shared rows: the addresses of a shell's files", () => {
  assert.equal(assets.hash, rows.hash);
  for (const row of rows.files) {
    const file = assets.lookup(row.path);
    assert.deepEqual([file?.name, file?.hash, file?.contentType], [row.name, row.blake3, row.type]);
  }
  // The order they are given in is not part of what they are.
  assert.equal(ShellAssets.fromFiles([...files].reverse()).hash, rows.hash);
});

test("the shared rows: the HTML of a page that loads the shell", () => {
  assert.ok(rows.pages.length > 0);
  for (const row of rows.pages) {
    const frame = row.frame === null ? undefined : new Uint8Array(Buffer.from(row.frame, "hex"));
    const tree = frame === undefined ? undefined : new Tree();
    if (frame !== undefined) tree!.applySnapshot(decodeOps(frame));
    const shell = { assets, route: row.route, capabilities: row.capabilities, frame };
    const html = pageHtml(tree, { path: row.path, origin: row.origin ?? undefined, shell });
    assert.equal(html, row.html.map((line) => `${line}\n`).join(""), row.path);
  }
});

const pages = [
  livePage({ route: "/live", capabilities: ["Navigator"], start: () => 0, render: (n) => box({ key: "n" }, text(String(n))) }),
  livePage({ route: "/refused", start: async (): Promise<number> => { throw new Error("no"); }, render: () => box({}) }),
  livePage({ route: "/undrawn", start: () => 0, render: () => { throw new Error("boom"); } }),
  { route: "/still", render: () => box({}, text("Still")) },
];
const site = new Site(pages, { log: () => {}, shell: assets });

function ask(of: Site, target: string, headers: Record<string, string> = {}, method = "GET"): Promise<Answer> {
  return of.answer({ method, path: target, headers: new Map(Object.entries({ host: "shop.test", ...headers }).map(([k, v]) => [k, [v]])) });
}

function header(a: Answer, name: string): string | undefined {
  return a.headers.find(([k]) => k === name)?.[1];
}

test("the pages with logic load the shell, and none is started for its HTML", async () => {
  const live = Buffer.from((await ask(site, "/live")).body).toString();
  assert.ok(live.includes(`<script type="module" src="${assets.path("boot.js")}"></script>\n</head>`), live);
  assert.match(live, /<\/main>\n<script type="application\/json" id="rweb-boot">\{"route":"\/live","capabilities":4,"frame":"[A-Za-z0-9_-]+","runs":"server"\}<\/script>\n<\/body>/);
  // One that could not be drawn: its stream says so to the shell.
  const undrawn = Buffer.from((await ask(site, "/undrawn")).body).toString();
  assert.ok(undrawn.includes(`{"route":"/undrawn","capabilities":0,"runs":"server"}`), undrawn);
  // Nothing runs these, so they have no script, and no page has one without a shell.
  for (const target of ["/still", "/refused", "/nowhere"]) {
    assert.ok(!Buffer.from((await ask(site, target)).body).toString().includes("<script"), target);
  }
  const without = new Site(pages, { log: () => {} });
  assert.ok(!Buffer.from((await ask(without, "/live")).body).toString().includes("<script"));
  assert.equal(site.openPages, 0);
});

test("a file of the shell is served whole, for good, in a coding the client takes where that is smaller", async () => {
  const module = files.find(([name]) => name.endsWith(".wasm"))!;
  const [name, bytes] = module;
  const target = assets.path(name);
  const tag = rows.files.find((f) => f.name === name)!.blake3;
  const plain = await ask(site, target);
  assert.equal(plain.status, 200);
  assert.deepEqual(plain.headers, [
    ["content-type", "application/wasm"],
    ["cache-control", "public, max-age=31536000, immutable"],
    ["etag", `"${tag}"`],
    ["vary", "Accept-Encoding"],
    ["x-content-type-options", "nosniff"],
  ]);
  assert.equal(toHex(plain.body), toHex(bytes));

  const [coding, suffix] = nativeZstdAvailable() ? ["zstd", ".zst"] : ["gzip", ".gz"];
  const coded = await ask(site, target, { "accept-encoding": "gzip, deflate, br, zstd" });
  assert.equal(header(coded, "content-encoding"), coding);
  assert.equal(header(coded, "etag"), `"${tag}${suffix}"`);
  assert.ok(coded.body.length < bytes.length / 10);
  // A site told not to use Node's zstd compresses with gzip, whichever Node it runs on.
  const raw = new Site(pages, { log: () => {}, shell: assets, zstd: "raw" });
  const gzip = await ask(raw, target, { "accept-encoding": "gzip, deflate, br, zstd" });
  assert.equal(header(gzip, "etag"), `"${tag}.gz"`);
  assert.equal(toHex(new Uint8Array(zlib.gunzipSync(gzip.body))), toHex(bytes));
  // The entry is so small here that no coding makes it smaller.
  assert.equal(header(await ask(raw, assets.path("boot.js"), { "accept-encoding": "gzip" }), "content-encoding"), undefined);

  const head = await ask(site, target, { "accept-encoding": "gzip, zstd" }, "HEAD");
  assert.deepEqual([head.status, head.body.length, head.headers], [200, 0, coded.headers]);

  // The tag of the form it would get, or any.
  const cases: [string, string | undefined, number][] = [
    [`"${tag}"`, undefined, 304],
    [`W/"x", "${tag}"`, undefined, 304],
    ["*", undefined, 304],
    [`"${tag}"`, "gzip, zstd", 200],
    [`"${tag}${suffix}"`, "gzip, zstd", 304],
    [`"${tag}${suffix}"`, undefined, 200],
    [tag, undefined, 200],
  ];
  for (const [match, accept, status] of cases) {
    const a = await ask(site, target, { "if-none-match": match, ...(accept === undefined ? {} : { "accept-encoding": accept }) });
    assert.equal(a.status, status, `${match} with ${accept}`);
    if (status === 304) assert.deepEqual([a.body.length, header(a, "content-type"), header(a, "vary")], [0, undefined, "Accept-Encoding"]);
  }
});

test("any other path under the shell's is not found, and nothing is posted there", async () => {
  const good = assets.path("boot.js");
  const bad = [
    good.replace(assets.hash, assets.hash.toUpperCase()),
    good.replace(assets.hash, "0".repeat(64)),
    `${good}/`,
    `${good}x`,
    good.replace("boot.js", "./boot.js"),
    good.replace("boot.js", "%62oot.js"),
    good.replace("boot.js", ""),
    "/_rweb/shell/",
    "/_rweb/shell",
  ];
  for (const target of bad) assert.equal((await ask(site, target)).status, 404, target);
  assert.equal((await ask(new Site(pages, { log: () => {} }), good)).status, 404, "a site without a shell");
  const post = await ask(site, good, {}, "POST");
  assert.deepEqual([post.status, header(post, "allow")], [405, "GET, HEAD"]);
});

test("what cannot be a shell is refused when it is read", () => {
  const entry: [string, Uint8Array] = ["boot.js", utf8("x")];
  const refused: [[string, Uint8Array][], RegExp][] = [
    [[], /no `boot\.js`/],
    [[["shell.wasm", utf8("x")]], /no `boot\.js`/],
    [[entry, entry], /two files named `boot\.js`/],
    [[entry, ["big.wasm", new Uint8Array(MAX_SHELL_BYTES)]], /more than 67108864/],
    ...["", ".js", ".wasm", "a.ts", "a.js.map", "a/b.js", "../b.js", "a..js", ".a.js", "a b.js", "é.js", "a.js\n", `${"a".repeat(126)}.js`].map((name): [[string, Uint8Array][], RegExp] => [[entry, [name, utf8("x")]], /not a shell file name/]),
  ];
  for (const [set, why] of refused) {
    assert.throws(() => ShellAssets.fromFiles(set), (err) => err instanceof SiteError && why.test(err.message), JSON.stringify(set.map(([name]) => name)));
  }
});

/** Runs `f` with a new folder, removed whatever comes of it. */
async function inFolder(f: (dir: string) => Promise<void> | void): Promise<void> {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "rweb-shell-"));
  try {
    await f(dir);
  } finally {
    fs.rmSync(dir, { recursive: true });
  }
}

test("a folder is read as its build writes it, and the rest of what is there left out", () =>
  inFolder((dir) => {
    assert.throws(() => ShellAssets.fromDir(path.join(dir, "none")), SiteError);
    assert.throws(() => ShellAssets.fromDir(dir), /no `boot\.js`/);
    for (const [name, bytes] of files) fs.writeFileSync(path.join(dir, name), bytes);
    fs.writeFileSync(path.join(dir, "rweb_wasm_shell.d.ts"), "declare const x: 1;");
    fs.writeFileSync(path.join(dir, "package.json"), "{}");
    fs.writeFileSync(path.join(dir, ".hidden.js"), "x");
    fs.mkdirSync(path.join(dir, "snippets.js"));
    assert.equal(ShellAssets.fromDir(dir).hash, rows.hash);
  }));

test("over HTTP a file kept by the client is not sent again, and its 304 has no length", async () => {
  const { server, address } = await serve(site);
  try {
    const got = await new Promise<{ status: number | undefined; headers: http.IncomingHttpHeaders; size: number }>((resolve, reject) => {
      const headers = { "if-none-match": "*" };
      http.get({ host: "127.0.0.1", port: address.port, path: assets.path("boot.js"), headers, agent: false }, (res) => {
        let size = 0;
        res.on("data", (part: Buffer) => (size += part.length)).on("end", () => resolve({ status: res.statusCode, headers: res.headers, size }));
      }).on("error", reject);
    });
    assert.deepEqual([got.status, got.size, got.headers["content-length"]], [304, 0, undefined]);
  } finally {
    server.close();
  }
});
