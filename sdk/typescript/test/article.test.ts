// Pages that are read: an article in frames a screen at a time, what an older client gets in
// their place, and the same article as HTML and as Markdown.

import assert from "node:assert/strict";
import { test } from "node:test";

import { Article, articleParts, contentPage, FIRST_FLIGHT_BYTES, FIRST_PART_BYTES, MAX_PART_BYTES, PART_BYTES } from "../src/article.js";
import type { Desc } from "../src/build.js";
import {
  article, box, button, code, code_block, emphasis, figure, heading, item, item_list, link, paragraph, picture, quote, rule, strong, struck, table, table_cell, table_row, text,
} from "../src/elements.js";
import { LoadError, Refusal, ViewError } from "../src/errors.js";
import { FLAGS, KIND } from "../src/frames.js";
import { treeHtml } from "../src/html.js";
import { CONTENT_LIMITS } from "../src/limits.js";
import type { Answer } from "../src/request.js";
import { ShellAssets } from "../src/shell.js";
import { Site } from "../src/site.js";
import { dump, parseOps } from "../src/text.js";
import { Tree } from "../src/tree.js";
import { ByteReader, concat, toHex } from "../src/wire.js";
import { nativeZstdAvailable } from "../src/zstd.js";
import { decodeOps, decodeStream } from "./client.js";

const VIEW = "application/x-rweb-frame;level=6";

/** A text of `n` paragraphs that say which they are. */
function long(n: number): Desc {
  return article({ title: "Long" }, ...Array.from({ length: n }, (_, i) => paragraph({}, text(`Paragraph ${i} of ${n}. ${"All work and no play. ".repeat(8)}`))));
}

const short = article({}, heading({ heading_level: 2 }, text("A  short\none")), paragraph({}, text("With "), link("a link", { href: "/x" }), text(".")));

const site = (options = {}) =>
  new Site(
    [
      contentPage({ route: "/long/{n}", content: (ctx) => long(Number(ctx.param("n"))) }),
      contentPage({ route: "/short", content: async () => short }),
      contentPage({ route: "/gone", content: () => { throw new LoadError(410, "it was withdrawn"); } }),
      contentPage({ route: "/private", content: (ctx) => { if (ctx.request.cookie("session") === undefined) throw new Refusal("sign in first"); return short; } }),
      contentPage({ route: "/broken", content: () => article({}, button({}, text("Buy"))) }),
      contentPage({ route: "/box", content: () => box({}, text("Not an article")) }),
    ],
    { zstd: "raw", log: () => {}, ...options },
  );

function ask(of: Site, path: string, headers: Record<string, string>, method = "GET"): Promise<Answer> {
  return of.answer({ method, path, headers: new Map(Object.entries(headers).map(([k, v]) => [k, [v]])) });
}

function header(a: Answer, name: string): string | undefined {
  return a.headers.find(([k]) => k === name)?.[1];
}

/** The parts `a` is sent in. */
async function parts(a: Answer): Promise<Uint8Array[]> {
  if (a.stream === undefined) return [a.body];
  assert.equal(a.body.length, 0);
  const out: Uint8Array[] = [];
  for (let part = await a.stream.next(); part !== undefined; part = await a.stream.next()) out.push(part);
  return out;
}

/** The articles in the content frames `payloads`, each a tree of its own. */
function articles(payloads: readonly Uint8Array[]): Tree[] {
  const out: Tree[] = [];
  for (const payload of payloads) {
    const r = new ByteReader(payload);
    while (r.left > 0) {
      const tree = new Tree();
      tree.applySnapshot(decodeOps(r.sized().rest()), CONTENT_LIMITS);
      out.push(tree);
    }
  }
  return out;
}

/** The lines of `tree`'s dump without the numbers of its nodes. */
const lines = (tree: Tree) => dump(tree).split("\n").slice(0, -1).map((l) => l.replace(/^( *)\d+ /, "$1"));

/** What a reader has after the content frames `payloads`: the first article, then the blocks of the others. */
function read(payloads: readonly Uint8Array[]): string[] {
  return articles(payloads).flatMap((tree, i) => {
    const [article, ...blocks] = lines(tree);
    assert.match(article!, i === 0 ? /^article / : /^article fallback=box$/);
    return i === 0 ? [article!, ...blocks] : blocks;
  });
}

test("a long article goes a screen first, then the rest, and says when that was all", async () => {
  const whole = new Article(long(2000));
  for (const [accept, kind] of [[VIEW, KIND.CONTENT_ZSTD], [`${VIEW};frames=plain`, KIND.CONTENT]] as const) {
    const a = await ask(site(), "/long/2000", { accept });
    const sent = await parts(a);
    assert.ok(sent.length > 2, `${sent.length} parts`);
    // The first is a stream of its own, but for its end: a reader draws it before the next comes.
    assert.ok(sent[0]!.length <= FIRST_FLIGHT_BYTES, `the first is ${sent[0]!.length} bytes`);
    const start = decodeStream(sent[0]!);
    assert.equal(start.flags, FLAGS.PAGE_DATA);
    assert.deepEqual(start.frames.map((f) => f.kind), [KIND.ROUTE_HEADER, kind]);
    const { frames } = decodeStream(concat(sent));
    assert.deepEqual(new Set(frames.slice(1, -1).map((f) => f.kind)), new Set([kind]));
    assert.deepEqual(frames.at(-1), { kind: KIND.CONTENT_END, payload: new Uint8Array() });
    const batches = frames.slice(1, -1).map((f) => f.payload);
    assert.equal(batches.length, sent.length);
    assert.deepEqual(read(batches), lines(whole.tree));
  }
});

test("each part after the first is twice the one before, up to a bound", () => {
  const sizes = [...articleParts(new Article(long(8000)), "raw")].slice(1, -1).map((p) => p.batches.length);
  const due = [PART_BYTES, 2 * PART_BYTES, ...sizes.slice(2).map(() => MAX_PART_BYTES)];
  assert.ok(sizes.length > 4, String(sizes));
  // Each ends with the block that reaches its size.
  sizes.forEach((n, i) => assert.ok(n >= due[i]! && n < due[i]! + 1024, `${n} for ${due[i]}`));
});

test("a block is the same bytes wherever it is in the article", () => {
  const block = () => paragraph({}, text("With "), link("a link", { href: "/x" }));
  const [a, b, rest] = articles([...articleParts(new Article(article({ title: "T" }, block(), block(), item_list({}, item({}, block())))), "raw")].map((p) => p.batches)).slice(1).map(dump);
  assert.equal(a, b);
  assert.equal(a, '1 article fallback=box\n  2 paragraph fallback=box\n    3 text "With "\n    4 link fallback=text href="/x" "a link"\n');
  assert.match(rest!, /^1 article fallback=box\n {2}2 item_list /);
});

test("an article has no templates", () => {
  const start = "create 1 article fallback=box\nroot 1\n";
  // A few bytes would stand for many blocks, in each of the articles a frame may hold.
  const cases = [
    [`${start}template 1 0 0:rule fallback=box\nuse_template 1 2 1 0\nuse_template 1 3 1 1`, "too_many_templates"],
    [`${start}create 2 rule fallback=box\ninsert 1 0 2\ntemplate 1 0 0:rule fallback=box`, "too_many_templates"],
    [`${start}use_template 1 2 1 0`, "no_such_template"],
  ] as const;
  for (const [ops, code] of cases) assert.throws(() => new Tree().applySnapshot(parseOps(ops), CONTENT_LIMITS), (e: unknown) => e instanceof ViewError && e.code === code, ops);
});

test("the first part is as much as fits, and at least a block", () => {
  const first = (desc: Desc, zstd: "raw" | "auto" = "raw") => [...articleParts(new Article(desc), zstd)][0]!;
  const full = first(long(2000));
  assert.ok(full.zstd!.length <= FIRST_PART_BYTES && full.zstd!.length > (FIRST_PART_BYTES * 3) / 4, String(full.zstd!.length));
  assert.equal(full.last, false);
  if (nativeZstdAvailable()) assert.ok(first(long(2000), "auto").batches.length > full.batches.length, "compressed, more of it fits");
  const all = [...articleParts(new Article(article({}, paragraph({}, text("x".repeat(50_000))), paragraph({}, text("y")))), "raw")];
  assert.deepEqual(all.map((p) => p.last), [false, true]);
  assert.ok(all[0]!.zstd!.length > FIRST_PART_BYTES);
  const none = [...articleParts(new Article(article({})), "raw")];
  assert.deepEqual(none.map((p) => p.last), [true]);
});

test("an article that fits in one part is one answer, with its end", async () => {
  const a = await ask(site(), "/short", { accept: VIEW });
  assert.equal(a.stream, undefined);
  assert.deepEqual(decodeStream(a.body).frames.map((f) => f.kind), [KIND.ROUTE_HEADER, KIND.CONTENT_ZSTD, KIND.CONTENT_END]);
  // A frame-only answer is the first part, and its end only when that is all.
  const ahead = { accept: VIEW, "x-rweb-mode": "frame", "x-rweb-purpose": "ahead" };
  for (const [path, end] of [["/short", [KIND.CONTENT_END]], ["/long/2000", []]] as const) {
    const s = decodeStream((await ask(site(), path, ahead)).body);
    assert.equal(s.flags, FLAGS.FRAME_ONLY);
    assert.deepEqual(s.frames.map((f) => f.kind), [KIND.ROUTE_HEADER, KIND.CONTENT_ZSTD, ...end]);
  }
});

test("a client that does not say it reads these elements gets a page without logic, all of it at once", async () => {
  for (const accept of ["application/x-rweb-frame", "application/x-rweb-frame;level=5"]) {
    const a = await ask(site(), "/long/400", { accept });
    const s = decodeStream(a.body);
    assert.equal(s.flags, 0);
    assert.deepEqual(s.frames.map((f) => f.kind), [KIND.ROUTE_HEADER, KIND.FIRST_FRAME_ZSTD]);
    const tree = new Tree();
    tree.applySnapshot(decodeOps(s.frames[1]!.payload), CONTENT_LIMITS);
    assert.equal(dump(tree), dump(new Article(long(400)).tree));
    // One with more nodes than such a client takes is told so, not left out.
    const over = decodeStream((await ask(site(), "/long/10000", { accept })).body);
    assert.equal(over.frames.at(-1)!.kind, KIND.SERVER_ERROR);
  }
});

test("the parts of a plain stream are coded one by one, so that each can be read when it comes", async () => {
  const accept = `${VIEW};frames=plain`;
  // gzip has no end between two parts that every client reads on after.
  const plain = await ask(site(), "/long/2000", { accept, "accept-encoding": "gzip" });
  assert.equal(header(plain, "content-encoding"), undefined);
  if (!nativeZstdAvailable()) return;
  const coded = await ask(site({ zstd: "auto" }), "/long/2000", { accept, "accept-encoding": "gzip, zstd" });
  assert.equal(header(coded, "content-encoding"), "zstd");
  const { zstdDecompressSync } = (await import("node:zlib")) as unknown as { zstdDecompressSync(b: Uint8Array): Uint8Array };
  const opened = (await parts(coded)).map((p) => new Uint8Array(zstdDecompressSync(p)));
  assert.equal(decodeStream(concat(opened)).frames.at(-1)!.kind, KIND.CONTENT_END);
});

test("why there is no article is the answer, in each form", async () => {
  const cases: [string, number, string][] = [
    ["/gone", 410, "it was withdrawn"],
    ["/private", 403, "sign in first"],
    ["/broken", 500, "the page failed on its server"],
    ["/box", 500, "the page failed on its server"],
  ];
  for (const [path, status, message] of cases) {
    const html = await ask(site(), path, { accept: "text/html" });
    assert.equal(html.status, status, path);
    assert.ok(new TextDecoder().decode(html.body).includes(message));
    for (const mode of ["full", "frame"]) {
      const s = decodeStream((await ask(site(), path, { accept: VIEW, "x-rweb-mode": mode })).body);
      assert.equal(s.flags, mode === "full" ? FLAGS.PAGE_DATA : FLAGS.FRAME_ONLY);
      assert.deepEqual(s.frames.map((f) => f.kind), [KIND.ROUTE_HEADER, KIND.SERVER_ERROR]);
      const p = s.frames[1]!.payload;
      assert.equal(p[0]! | (p[1]! << 8), status);
      assert.equal(new TextDecoder().decode(p.subarray(2)), message);
    }
  }
  assert.equal((await ask(site(), "/private", { accept: "text/html", cookie: "session=1" })).status, 200);
  assert.throws(() => new Article(box({})), (e: unknown) => e instanceof ViewError && e.code === "misplaced");
  const said: string[] = [];
  await ask(site({ log: (m: string) => said.push(m) }), "/broken", { accept: VIEW });
  assert.match(said.join("\n"), /cannot load \/broken .*misplaced.*the node at \/0/s);
});

const shell = ShellAssets.fromFiles([["boot.js", new Uint8Array([1])]]);

test("its HTML is the elements HTML has for it, its first screen first, and no script", async () => {
  const whole = new Article(long(2000));
  const a = await ask(site({ shell }), "/long/2000", { accept: "text/html" });
  const sent = await parts(a);
  assert.ok(sent.length > 3);
  const first = new TextDecoder().decode(sent[0]!);
  assert.ok(sent[0]!.length >= FIRST_FLIGHT_BYTES && sent[0]!.length < FIRST_FLIGHT_BYTES + 1024, String(sent[0]!.length));
  assert.ok(first.includes("<title>Long</title>") && first.includes("Paragraph 3 of"));
  assert.ok(first.endsWith("</p>"), "it ends between two blocks");
  const html = new TextDecoder().decode(concat(sent));
  assert.ok(html.includes(`<main>\n${treeHtml(whole.tree)}\n</main>`));
  for (const html of [new TextDecoder().decode(concat(sent)), new TextDecoder().decode((await ask(site({ shell }), "/short", { accept: "text/html" })).body)]) {
    assert.ok(!html.includes("<script") && !html.includes("modulepreload") && !html.includes("<style"));
  }
  const head = await ask(site(), "/long/2000", { accept: "text/html" }, "HEAD");
  assert.deepEqual([head.status, head.headers, head.body.length, head.stream], [200, a.headers, 0, undefined]);
});

test("its title and description are its own, else its first heading's and paragraph's", async () => {
  const html = new TextDecoder().decode((await ask(site(), "/short", { accept: "text/html" })).body);
  assert.ok(html.includes("<title>A short one</title>"), html);
  assert.ok(html.includes('<meta name="description" content="With a link.">'), html);
  assert.equal(new Article(article({ title: "T" }, heading({ heading_level: 1 }, text("H")))).title, "T");
  assert.equal(new Article(article({}, paragraph({}, text(" ")))).description, undefined);
});

test("its Markdown says what each block is", async () => {
  const cells = (...words: string[]) => words.map((w) => table_cell({}, ...(w === "" ? [] : [paragraph({}, text(w))])));
  const page = contentPage({
    route: "/",
    content: () =>
      article(
        { title: "All *of* it" },
        heading({ heading_level: 2 }, text("A heading")),
        paragraph({}, text("1. not a list, "), strong("bold", { italic: true }), struck("gone"), link("a", { href: "/a" }), link("b", { href: "/a", monospace: true }), text("  end")),
        item_list({ list_start: 9 }, item({}, paragraph({}, text("nine")), code_block("x\n\ny")), item({}, paragraph({}, text("ten")))),
        quote({}, paragraph({ as_written: true }, text("one\ntwo"))),
        code_block("```\n", { language: "a b" }),
        table({}, table_row({}, ...cells("a|b", "")), table_row({}, ...cells("c", "d", "e"))),
        table({}, table_row({ header_row: true }, table_cell({ text_align: "right" }, paragraph({}, code("`")))), table_row({}, table_cell({}, paragraph({}, text("x")), paragraph({}, text("y"))))),
        rule(),
        picture("a cat", { src: "/cat.png" }),
        picture("no cat"),
        figure({}, picture("a dog", { src: "/dog.png" }), paragraph({}, emphasis("Rex"))),
        box({}, paragraph({}, text("in a box"))),
        text("alone"),
        paragraph({}),
      ),
  });
  const a = await ask(new Site([page]), "/", { accept: "text/markdown" });
  assert.equal(
    new TextDecoder().decode(a.body),
    `# All \\*of\\* it

## A heading

1\\. not a list, ***bold***~~gone~~[a\`b\`](</a>) end

9. nine

   \`\`\`
   x

   y
   \`\`\`
10. ten

> one\\
> two

\`\`\`\`ab
\`\`\`
\`\`\`\`

|  |  |  |
| --- | --- | --- |
| a\\|b |  |  |
| c | d | e |

| \`\` \` \`\` |
| ---: |
| x y |

---

![a cat](</cat.png>)

no cat

![a dog](</dog.png>)\\
*Rex*

in a box

alone
`,
  );
});

test("the frames of one article are the same bytes however often it is asked for", async () => {
  const [a, b] = [await parts(await ask(site(), "/long/300", { accept: VIEW })), await parts(await ask(site(), "/long/300", { accept: VIEW }))];
  assert.equal(toHex(concat(a)), toHex(concat(b)));
});
