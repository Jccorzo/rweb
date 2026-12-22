// Text, links and images: how a description of each is written, its HTML, which URLs a page may
// lead to or load, and the rules on where each may be and what it must have.

import assert from "node:assert/strict";
import { test } from "node:test";

import type { Desc } from "../src/build.js";
import { box, button, checkbox, code, emphasis, heading, image, link, link_box, paragraph, px, strong, text } from "../src/elements.js";
import { ViewError } from "../src/errors.js";
import { treeHtml } from "../src/html.js";
import { DEFAULT_LIMITS } from "../src/limits.js";
import { encodeOps } from "../src/ops.js";
import { Producer } from "../src/producer.js";
import { formatOp } from "../src/text.js";
import { Tree } from "../src/tree.js";
import { urlProblem } from "../src/url.js";
import { utf8 } from "../src/wire.js";

function html(desc: Desc): string {
  const p = new Producer();
  p.render(desc);
  return treeHtml(p.tree);
}

function refuses(desc: Desc, code: string, where: string): void {
  assert.throws(
    () => new Producer().render(desc),
    (e: unknown) => {
      assert.ok(e instanceof ViewError, String(e));
      assert.equal(e.code, code, e.message);
      assert.equal(e.where, where, e.message);
      return true;
    },
  );
}

const picture = { src: "/chair.png", image_width: 320, image_height: 200 };

test("each element is written with its fallback and its properties", () => {
  const p = new Producer();
  const page = (href: string) => box({}, paragraph({}, text("See "), link("all", { href })), image("A chair", picture));
  assert.deepEqual(p.render(page("/orders")).ops.map(formatOp), [
    "create 1 box",
    "root 1",
    "create 2 paragraph fallback=box",
    "insert 1 0 2",
    "create 3 text",
    'text 3 "See "',
    "insert 2 0 3",
    "create 4 link fallback=text",
    'set 4 href="/orders"',
    'text 4 "all"',
    "insert 2 1 4",
    "create 5 image fallback=text",
    'set 5 src="/chair.png" image_width=320 image_height=200',
    'text 5 "A chair"',
    "insert 1 1 5",
  ]);
  assert.deepEqual(p.render(page("/orders?page=2")).ops.map(formatOp), ['set 4 href="/orders?page=2"']);
});

test("each element's HTML", () => {
  assert.equal(
    html(
      box(
        {},
        heading({ heading_level: 2 }, text("Order 7")),
        paragraph({ key: "about", gap: px(1) }, text("It is "), strong("paid", { key: "s" }), emphasis(" and sent "), code("A-7"), link("back", { label: "All", href: "/orders?a=1&b='2'" })),
        image("A <green> chair", picture),
        link_box({ padding_top: px(8), href: "https://shop.test/chairs" }, text("More")),
      ),
    ),
    '<div data-rweb-node="1" class="rweb-box">' +
      '<h2 data-rweb-node="2" class="rweb-heading" style="margin:0;">Order 7</h2>' +
      '<p data-rweb-node="4" class="rweb-text" style="margin:0;gap:1px;" data-rweb-id="about">It is ' +
      '<strong data-rweb-node="6" data-rweb-id="s">paid</strong><em data-rweb-node="7"> and sent </em><code data-rweb-node="8">A-7</code>' +
      '<a data-rweb-node="9" class="rweb-link" aria-label="All" href="/orders?a=1&amp;b=&#39;2&#39;">back</a></p>' +
      '<img data-rweb-node="10" class="rweb-image" style="display:block;max-width:100%;object-fit:contain;" src="/chair.png" alt="A &lt;green&gt; chair" width="320" height="200">' +
      '<a data-rweb-node="11" class="rweb-link-box" style="display:block;color:inherit;text-decoration:none;padding-top:8px;" href="https://shop.test/chairs">More</a>' +
      "</div>",
  );
});

test("a URL is relative or of a listed scheme, and what an author writes is encoded", () => {
  for (const good of ["/orders/1", "orders/1?q=1#top", "#top", "/a:b", "https://shop.test/a%20b", "HTTPS://shop.test", "mailto:a@b.c"]) {
    assert.equal(urlProblem(good), undefined, good);
  }
  for (const bad of ["", "javascript:alert(1)", "data:text/html,x", "file:///etc/passwd", ":x", "//evil.test/x", "java\tscript:x", " /a", "/\\evil.test", '/a"b', "/é"]) {
    assert.notEqual(urlProblem(bad), undefined, JSON.stringify(bad));
  }
  const p = new Producer();
  assert.deepEqual(p.render(link_box({ href: "/café \"x\"" })).ops.map(formatOp)[1], 'set 1 href="/caf%C3%A9%22x%22"');
  for (const bad of ["javascript:alert(1)", "java\tscript:alert(1)", "\t//evil.test", " ", 7 as unknown as string, "\ud800"]) {
    assert.throws(() => new Producer().render(link_box({ href: bad })), (e: unknown) => e instanceof ViewError && ["bad_url", "bad_value", "invalid_utf8"].includes(e.code), JSON.stringify(bad));
  }
});

test("a batch with a URL a page may not use is refused whole, however it is given", () => {
  const p = new Producer();
  p.render(link_box({ href: "/a" }));
  for (const bad of ["javascript:x", "//evil.test", ""]) {
    const tree = p.tree.clone();
    for (const entry of [{ tag: 71, value: { type: "url", value: bad } }, { tag: 71, raw: utf8(bad) }] as const) {
      const ops = [{ op: "set", id: 1, props: [entry] }] as const;
      assert.throws(() => tree.applyPatch(ops), (e: unknown) => e instanceof ViewError && e.code === "bad_url" && e.offset === encodeOps(ops).length - utf8(bad).length);
      assert.equal(treeHtml(tree), treeHtml(p.tree));
    }
  }
});

test("text, a link or an image a reader would refuse is refused, naming the node", () => {
  const at = (href: string) => ({ href });
  refuses(box({}, strong("x")), "misplaced", "/0");
  refuses(box({}, link("x", at("/"))), "misplaced", "/0");
  refuses(paragraph({}, box({})), "misplaced", "/0");
  refuses(paragraph({}, image("", picture)), "misplaced", "/0");
  refuses(link_box(at("/"), box({}, link_box(at("/")))), "misplaced", "/0/0");
  refuses(link_box(at("/"), paragraph({}, link("x", at("/")))), "misplaced", "/0/0");
  refuses(link_box(at("/"), box({ clickable: true })), "misplaced", "/0");
  refuses(link_box(at("/"), checkbox({})), "misplaced", "/0");
  refuses(button({}, paragraph({}, link("x", at("/")))), "misplaced", "/0/0");
  refuses(paragraph({}, link("x")), "missing_property", "/0");
  refuses(box({}, link_box()), "missing_property", "/0");
  refuses(heading(), "missing_property", "/");
  refuses(image("", { src: "/a", image_width: 1 }), "missing_property", "/");
  for (const heading_level of [0, 7]) refuses(heading({ heading_level }), "out_of_range", "/");
  for (const image_width of [0, DEFAULT_LIMITS.maxImageSide + 1]) refuses(image("", { ...picture, image_width }), "out_of_range", "/");
  const runs = (n: number) => paragraph({}, ...Array.from({ length: n }, () => text("x")));
  new Producer().render(runs(DEFAULT_LIMITS.maxRuns));
  refuses(runs(DEFAULT_LIMITS.maxRuns + 1), "too_many_runs", "/");
  const long = (n: number) => link_box(at(`/${"x".repeat(n - 1)}`));
  new Producer().render(long(DEFAULT_LIMITS.maxUrlBytes));
  refuses(long(DEFAULT_LIMITS.maxUrlBytes + 1), "url_too_long", "/");
  const images = (n: number) => box({}, ...Array.from({ length: n }, () => image("", picture)));
  new Producer().render(images(DEFAULT_LIMITS.maxImages));
  assert.throws(() => new Producer().render(images(DEFAULT_LIMITS.maxImages + 1)), /too_many_images/);
});

test("a patch is held to the same rules, and a refused one changes nothing", () => {
  const p = new Producer();
  const page = (clickable: boolean, href: string | undefined, images: number) =>
    link_box({ href }, box({ clickable }), ...Array.from({ length: images }, () => image("", picture)));
  p.render(page(false, "/a", DEFAULT_LIMITS.maxImages - 1));
  const before = treeHtml(p.tree);
  assert.throws(() => p.render(page(true, "/a", 1)), /misplaced/);
  assert.throws(() => p.render(page(false, undefined, 1)), /missing_property/);
  assert.throws(() => p.render(page(false, "/a", DEFAULT_LIMITS.maxImages + 1)), /too_many_images/);
  assert.equal(treeHtml(p.tree), before);
  // Images that were refused or removed do not count.
  p.render(page(false, "/a", 0));
  p.render(page(false, "/a", DEFAULT_LIMITS.maxImages));
});

test("an element this vocabulary does not have is taken for what is drawn instead", () => {
  const tree = new Tree();
  tree.applySnapshot([
    { op: "create", id: 1, element: 12, fallback: 1 },
    { op: "root", id: 1 },
  ]);
  const unknown = (fallback: number) => [
    { op: "create", id: 2, element: 4001, fallback },
    { op: "insert", parent: 1, index: 0, child: 2 },
  ] as const;
  assert.throws(() => tree.applyPatch(unknown(1)), /misplaced/);
  tree.applyPatch(unknown(2));
});
