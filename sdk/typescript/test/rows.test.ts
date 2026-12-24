// The rows a producer sends to a reader that knows templates: which of them share one, when it is
// declared, and that the reader gets what it would have got without. Then whom a live page sends
// them to: the client that said it knows them when it loaded the page, for as long as that is open.

import assert from "node:assert/strict";
import { test } from "node:test";

import { contentPage } from "../src/article.js";
import type { Desc, Props } from "../src/build.js";
import { article, box, button, link_box, list, list_rest, row, rule, text, text_input } from "../src/elements.js";
import { KIND } from "../src/frames.js";
import { DEFAULT_LIMITS, type Limits } from "../src/limits.js";
import { livePage } from "../src/live.js";
import { opLength, type Op } from "../src/ops.js";
import { Producer, type Produced } from "../src/producer.js";
import { SCENE_VERSION, scenePage } from "../src/scene.js";
import { ShellAssets } from "../src/shell.js";
import { Site } from "../src/site.js";
import { Template } from "../src/template.js";
import { dump, formatOp } from "../src/text.js";
import { Tree } from "../src/tree.js";
import { LEVEL, OPERATIONS, PROPERTIES } from "../src/vocab.js";
import { Client, decodeOps, decodeStream, direct, events, event, HOST, RESYNC, siteRequest } from "./client.js";
import { descOf } from "./trees.js";

const TEMPLATES = OPERATIONS.template.level;

/** Row `index` of a list of orders: a link to the order, with its state and, in some, why it came back. */
function order(index: number, state = "sent", why?: string): Desc {
  const words = [text(`Order ${index}`), text(state), ...(why === undefined ? [] : [text(why)])];
  return row({ row_index: index }, link_box({ href: `/orders/${index}` }, box({ label: "an order" }, ...words)));
}

function returned(index: number): Desc {
  return order(index, "sent", "The box was crushed.");
}

/** A list of 1,000 rows that holds `rows`. */
function long(...rows: Desc[]): Desc {
  return list({ total_rows: 1000, row_height: 20 }, ...rows, list_rest());
}

function range(from: number, to: number): number[] {
  return Array.from({ length: to - from }, (_, i) => from + i);
}

function lengthOf(ops: readonly Op[]): number {
  return ops.reduce((n, op) => n + opLength(op), 0);
}

/** How many templates `ops` declare, how many uses they make, and how many nodes one by one. */
function counts(ops: readonly Op[]): [number, number, number] {
  const count = (kind: Op["op"]) => ops.filter((op) => op.op === kind).length;
  return [count("template"), count("use_template"), count("create")];
}

/** A producer, the one for a reader without templates beside it, and the reader of each. */
class Pair {
  readonly limits: Limits;
  readonly producer: Producer;
  readonly plain: Producer;
  readonly reader = new Tree();
  readonly other = new Tree();

  constructor(limits: Partial<Limits> = {}) {
    this.limits = { ...DEFAULT_LIMITS, ...limits };
    this.producer = new Producer(this.limits, TEMPLATES);
    this.plain = new Producer(this.limits);
  }

  /** Renders `desc`, which both readers take: they hold the same nodes, and what the one got is no longer. */
  render(desc: Desc): readonly Op[] {
    const [sent, plain] = [this.producer.render(desc), this.plain.render(desc)];
    this.same(sent, plain);
    assert.deepEqual(descOf(this.reader), desc);
    return sent.ops;
  }

  same(sent: Produced, plain: Produced): void {
    assert.equal(sent.kind, plain.kind);
    read(this.reader, sent, this.limits);
    read(this.other, plain, this.limits);
    assert.equal(dump(this.reader), dump(this.other));
    assert.equal(dump(this.reader), dump(this.producer.tree));
    assert.ok(sent.bytes.length <= plain.bytes.length);
    assert.equal(sent.plainLength, plain.bytes.length);
    assert.deepEqual([plain.plainLength, counts(plain.ops).slice(0, 2)], [plain.bytes.length, [0, 0]]);
  }
}

/** `tree` after the bytes of `sent`. */
function read(tree: Tree, sent: Produced, limits: Limits): void {
  const ops = decodeOps(sent.bytes);
  if (sent.kind === "snapshot") tree.applySnapshot(ops, limits);
  else tree.applyPatch(ops, limits);
}

test("what rows share is said once", () => {
  const pair = new Pair();
  assert.deepEqual(pair.render(long(order(7), order(8), order(9))).map(formatOp), [
    'template 1 3 0:row fallback=box row_index=$1 1:link_box fallback=box href=$2 2:box label="an order" 3:text $3 3:text "sent"',
    "create 1 list fallback=box",
    "set 1 total_rows=1000 row_height=20",
    "root 1",
    'use_template 1 2 1 0 7 url:"/orders/7" "Order 7"',
    'use_template 1 7 1 1 8 url:"/orders/8" "Order 8"',
    'use_template 1 12 1 2 9 url:"/orders/9" "Order 9"',
    "create 17 list_rest fallback=box",
    "insert 1 3 17",
  ]);
  // The reader has it for the rows that come later: one of them is enough.
  assert.deepEqual(pair.render(long(order(8), order(9), order(10))).map(formatOp), ["remove 2", 'use_template 1 18 1 2 10 url:"/orders/10" "Order 10"']);
});

test("a reader below the level of templates gets none", () => {
  const pages = [0, 5, 20].map((from) => long(...range(from, from + 10).map((i) => order(i))));
  const sent = (p: Producer) => {
    const all = pages.map((desc) => p.render(desc));
    p.resync();
    return [...all, p.render(pages[0]!)];
  };
  const templates = (all: Produced[]) => all.map(({ ops }) => counts(ops)[0] + counts(ops)[1]);
  const plain = sent(new Producer());
  assert.deepEqual(templates(plain), [0, 0, 0, 0]);
  for (const level of range(0, TEMPLATES)) assert.deepEqual(sent(new Producer(DEFAULT_LIMITS, level)), plain);
  for (const level of [TEMPLATES, TEMPLATES + 1, 0xffff_ffff]) assert.deepEqual(templates(sent(new Producer(DEFAULT_LIMITS, level))), [11, 5, 10, 11], `level ${level}`);
});

test("a snapshot starts again with no template", () => {
  const pair = new Pair();
  pair.render(long(...range(0, 10).map((i) => order(i))));
  const desc = long(...range(5, 15).map((i) => order(i)));
  assert.deepEqual(counts(pair.render(desc)), [0, 5, 0]);
  for (const again of ["resync", "snapshot"]) {
    if (again === "resync") {
      pair.producer.resync();
      pair.plain.resync();
      assert.deepEqual(counts(pair.render(desc)), [1, 10, 2]);
    } else {
      // What says only how long the whole view is changes nothing.
      assert.ok(pair.producer.snapshotLength > 0);
      assert.deepEqual(counts(pair.render(long(...range(4, 14).map((i) => order(i))))), [0, 1, 0]);
      pair.render(desc);
      const length = pair.producer.snapshotLength;
      const whole = pair.producer.snapshot();
      pair.same(whole, pair.plain.snapshot());
      assert.deepEqual([counts(whole.ops), whole.plainLength], [[1, 10, 2], length]);
    }
    assert.deepEqual([...pair.reader.templates.keys()], [1]);
    // And what follows uses what that snapshot declared.
    assert.deepEqual(counts(pair.render(long(...range(6, 16).map((i) => order(i))))), [0, 1, 0]);
    pair.render(desc);
  }
});

test("rows that are not alike share no template", () => {
  // One row in three has a paragraph more: two kinds of rows, each with a template.
  const every = (from: number, to: number) => long(...range(from, to).map((i) => (i % 3 === 0 ? returned(i) : order(i))));
  const pair = new Pair();
  assert.deepEqual(counts(pair.render(every(0, 12))), [2, 12, 2]);
  assert.deepEqual([...pair.reader.templates.keys()], [1, 2]);
  assert.deepEqual(counts(pair.render(every(3, 15))), [0, 3, 0]);
  // A row that is like no other goes as it is, wherever it is among them.
  for (const odd of [0, 5, 9]) {
    const desc = long(...range(0, 10).map((i) => (i === odd ? returned(i) : order(i))));
    // The list, what stands for its other rows, and the six nodes of that row.
    assert.deepEqual(counts(new Pair().render(desc)), [1, 9, 8]);
  }
  // Each of these differs from the others in what it is made of, not in a value.
  const words = "a text that is long enough for a template to pay in two rows";
  const made = (props: Props, ...inside: Desc[]) => row(props, ...inside);
  const desc = long(
    made({ row_index: 0 }, text(words)),
    made({ row_index: 1 }, box({}, text(words))),
    made({ row_index: 2, label: "labelled" }, text(words)),
    made({ row_index: 3, key: "named" }, text(words)),
  );
  assert.deepEqual(counts(new Pair().render(desc)), [0, 0, 11]);
});

test("a template is declared only if it pays", () => {
  // Rows of one node each, with a number of texts that differ in all of them: the more there are,
  // the less there is to share.
  const names = ["key", "label", "name", "tooltip", "value"] as const;
  const one = (row_index: number, texts: number) => row({ row_index, ...Object.fromEntries(names.slice(0, texts).map((name, i) => [name, `${"abcde"[i]}${row_index}`])) });
  const signs = new Set<number>();
  for (const rows of [1, 2, 3]) {
    for (const texts of range(0, 6)) {
      const of = range(0, rows).map((i) => one(i, texts));
      const sent = new Pair().render(long(...of));
      const plain = new Producer().render(long(...of)).ops;
      // What it would take with a template, whether or not there is one.
      const template = Template.of(of)!;
      const uses = of.map((desc, index): Op => ({ op: "use_template", template: 1, first: 2 + index, attach: { parent: 1, index }, values: template.values(desc)! }));
      const isRow = (op: Op) => ("id" in op && op.id >= 2 && op.id < 2 + rows) || (op.op === "insert" && op.child < 2 + rows);
      const gain = lengthOf(plain.filter(isRow)) - lengthOf([{ op: "template", id: 1, template }, ...uses]);
      if (gain > 0 && rows > 1) {
        assert.deepEqual(counts(sent), [1, rows, 2], `${rows} ${texts}`);
        assert.equal(lengthOf(plain) - lengthOf(sent), gain);
      } else {
        assert.deepEqual(sent, plain, `${rows} ${texts}`);
      }
      if (rows > 1) signs.add(Math.sign(gain));
    }
  }
  // Some would take more, some as much, and some less.
  assert.equal(signs.size, 3);
});

test("what differed once has a hole from then on", () => {
  const pair = new Pair();
  const states = (from: number, ...all: string[]) => long(...all.map((state, i) => order(from + i, state)));
  pair.render(states(0, "sent", "sent", "sent", "sent"));
  // The word that was the same in all rows is another in these. A template for them has a hole
  // there, and stays beside the one the reader has.
  const packed = pair.render(states(6, "packed", "packed", "packed", "sent"));
  assert.deepEqual(counts(packed), [1, 4, 0]);
  assert.equal(formatOp(packed[0]!), 'template 2 4 0:row fallback=box row_index=$1 1:link_box fallback=box href=$2 2:box label="an order" 3:text $3 3:text $4');
  // Each row by the one that says the most of it.
  const which = (ops: readonly Op[]) => ops.flatMap((op) => (op.op === "use_template" ? [op.template] : []));
  assert.deepEqual(which(packed), [2, 2, 2, 1]);
  const later = pair.render(states(10, "lost", "sent", "packed", "sent"));
  assert.deepEqual([counts(later), which(later)], [[0, 4, 0], [2, 1, 2, 1]]);
});

test("a new template goes on from the last of its kind", () => {
  const pair = new Pair();
  const parcel = (index: number) => row({ row_index: index }, link_box({ href: `/orders/${index}` }, box({ label: "a parcel" }, text(`Order ${index}`), text("sent"))));
  assert.deepEqual(counts(pair.render(long(order(0), order(1)))), [1, 2, 2]);
  assert.deepEqual(counts(pair.render(long(order(0), order(1), order(2, "lost")))), [1, 1, 0]);
  // Both say the word that the first template has in every use. The second has a hole there, and so
  // does the third.
  const sent = pair.render(long(order(2, "lost"), parcel(3), parcel(4)));
  assert.equal(formatOp(sent[0]!), "template 3 5 0:row fallback=box row_index=$1 1:link_box fallback=box href=$2 2:box label=$3 3:text $4 3:text $5");
  assert.deepEqual(sent.flatMap((op) => (op.op === "use_template" ? [op.template] : [])), [3, 3]);
});

test("a row is a use only as far as its ids count up", () => {
  const bare = (index: number) => row({ row_index: index }, link_box({ href: `/orders/${index}` }, box({ label: "an order" }, text(`Order ${index}`), box({}))));
  // In one row of three, and in two of four, a node is another later: its text has an id of its own
  // then, though the row is like the others.
  for (const [other, whole] of [
    [[1], [1, 2, 7]],
    [[1, 2], [2, 4, 4]],
  ] as const) {
    const all = range(0, other.length + 2);
    const pair = new Pair();
    pair.render(long(...all.map((i) => ((other as readonly number[]).includes(i) ? bare(i) : order(i)))));
    const desc = long(...all.map((i) => order(i)));
    assert.deepEqual(counts(pair.render(desc)), [0, 0, other.length]);
    for (const p of [pair.producer, pair.plain]) p.resync();
    // What comes after the last id that fits goes as it is.
    assert.deepEqual(counts(pair.render(desc)), whole);
  }
});

test("one row gets a template only beside those the reader has", () => {
  const pair = new Pair();
  const sent = (...states: string[]) => counts(pair.render(long(...states.map((state, i) => order(i, state)))));
  // A row that no other is like goes as it is, however much a template would say of it.
  assert.deepEqual(sent("sent"), [0, 0, 7]);
  // And so does the next one, by itself in its batch: what it is like was not sent as a use.
  assert.deepEqual(sent("sent", "sent"), [0, 0, 5]);
  assert.deepEqual(sent("sent", "sent", "sent", "sent"), [1, 2, 0]);
  // Now one row that differs from what is the same in those is enough for another.
  assert.deepEqual(sent("sent", "sent", "sent", "sent", "lost"), [1, 1, 0]);
  assert.deepEqual(sent("sent", "sent", "sent", "sent", "lost", "packed"), [0, 1, 0]);
});

test("a row that was a use is changed, moved and removed like any other", () => {
  const pair = new Pair();
  const named = (...rows: [string, string][]) => long(...rows.map(([key, state], i) => ({ ...order(i, state), props: { row_index: i, key } })));
  assert.deepEqual(counts(pair.render(named(["a", "sent"], ["b", "sent"], ["c", "sent"]))), [1, 3, 2]);
  // The word is a node of the use, the eleventh of the list's.
  assert.deepEqual(pair.render(named(["a", "sent"], ["b", "lost"], ["c", "sent"])).map(formatOp), ['text 11 "lost"']);
  // The last row goes first: it is moved, and says what is another now.
  const moved = pair.render(named(["c", "sent"], ["a", "sent"], ["b", "lost"]));
  assert.deepEqual([formatOp(moved[0]!), counts(moved)], ["insert 1 0 12", [0, 0, 0]]);
  // One goes, and another comes where it was, with ids of its own.
  assert.deepEqual(pair.render(named(["c", "sent"], ["d", "sent"], ["b", "lost"])).map(formatOp), ["remove 2", 'use_template 1 18 1 1 "d" 1 url:"/orders/1" "Order 1"']);
});

test("rows past a bound on templates go plainly", () => {
  const desc = long(...range(0, 8).map((i) => (i % 2 === 0 ? returned(i) : order(i))));
  const sent = (limits: Partial<Limits>, page = desc) => counts(new Pair(limits).render(page));
  // Four rows of six nodes and four of five, and two nodes beside them.
  assert.deepEqual(sent({}), [2, 8, 2]);
  // The kind that comes first gets the one template there may be.
  assert.deepEqual(sent({ maxTemplates: 1 }), [1, 4, 22]);
  assert.deepEqual(sent({ maxTemplates: 0 }), [0, 0, 46]);
  assert.deepEqual(sent({ maxTemplateNodes: 6 }), [2, 8, 2]);
  assert.deepEqual(sent({ maxTemplateNodes: 5 }), [1, 4, 26]);
  assert.deepEqual(sent({ maxTemplateNodes: 4 }), [0, 0, 46]);
  assert.deepEqual(sent({ maxTemplateHoles: 3 }), [2, 8, 2]);
  assert.deepEqual(sent({ maxTemplateHoles: 2 }), [0, 0, 46]);
  assert.deepEqual(sent({ maxTemplateBytes: 20 }), [0, 0, 46]);
  // One text or value that is too long keeps its own row from it, and no other.
  const texts = (index: number, words: string, label: string) => row({ row_index: index, label }, text(words));
  const page = long(...range(0, 5).map((i) => texts(i, i === 2 ? "nine more" : "short", i === 3 ? "ten or so." : "some")));
  assert.deepEqual(sent({ maxHoleBytes: 10 }, page), [1, 5, 2]);
  assert.deepEqual(sent({ maxHoleBytes: 9 }, page), [1, 4, 4]);
  assert.deepEqual(sent({ maxHoleBytes: 8 }, page), [1, 3, 6]);
});

test("the rows of a list in a row are looked at too", () => {
  const inner = (index: number, from: number, to: number) => row({ row_index: index }, long(...range(from, to).map((i) => order(i))));
  // One row that no other is like, with a list of rows that are.
  assert.deepEqual(counts(new Pair().render(long(inner(0, 0, 6)))), [1, 6, 5]);
  // Two rows alike in all that they hold are uses as a whole.
  assert.deepEqual(counts(new Pair().render(long(inner(0, 0, 2), inner(1, 2, 4)))), [1, 2, 2]);
  // Of two that are not, the rows in both share one, with that of a list beside it.
  const pair = new Pair();
  assert.deepEqual(counts(pair.render(long(inner(0, 0, 2), inner(1, 2, 5), order(2)))), [1, 5, 13]);
  assert.deepEqual(counts(pair.render(long(inner(0, 1, 4), inner(1, 2, 5), order(2)))), [0, 2, 0]);
});

test("kinds of rows get their templates in the order of the first of each", () => {
  const flat = (row_index: number, words: string) => row({ row_index }, text(words));
  const deep = (row_index: number, words: string) => row({ row_index }, box({}, text(words)));
  const alike = (row_index: number, words: string) => row({ row_index }, long(flat(0, words), flat(1, words)));
  const first = "the same in the first of these";
  const words = "the same in the rows of both lists";
  // To two rows alike come one more like those, one that is not, and one that differs from the first
  // in too many places for a template. The rows in the last two are looked at from the first on.
  for (const [one, other, nodes] of [
    [flat, deep, [2, 3]],
    [deep, flat, [3, 2]],
  ] as const) {
    const pair = new Pair({ maxTemplateHoles: 2 });
    assert.deepEqual(counts(pair.render(long(alike(0, first), alike(1, first)))), [1, 2, 2]);
    const both = row({ row_index: 3, label: "another" }, long(one(0, words), one(1, words), other(2, words), other(3, words)));
    const sent = pair.render(long(alike(0, first), alike(1, first), alike(2, first), both, alike(4, words)));
    assert.deepEqual(counts(sent), [2, 7, 6]);
    assert.deepEqual(sent.flatMap((op) => (op.op === "template" ? [op.template.nodes.length] : [])), nodes);
  }
});

test("a refused render declares nothing", () => {
  const pair = new Pair();
  // Twice the same row: no reader takes it.
  assert.throws(() => pair.producer.render(long(order(1), order(2), order(3), order(3))), /row_order/);
  assert.deepEqual(counts(pair.render(long(order(1), order(2)))), [1, 2, 2]);
  assert.throws(() => pair.producer.render(long(order(1), order(2), order(5), order(5), order(6))), /row_order/);
  assert.deepEqual(counts(pair.render(long(order(1), order(2), order(5)))), [0, 1, 0]);
});

test("a control in a row is sent again with what the user did", () => {
  const desc = (second: string) => long(...["1", second, "1"].map((words, i) => row({ row_index: i }, text_input(words, { label: "How many" }))));
  const pair = new Pair();
  assert.deepEqual(counts(pair.render(desc("1"))), [1, 3, 2]);
  // The user typed in the second. The rows are sent again: that one says after how many edits,
  // which is a property that the others do not have.
  const control = 5;
  assert.equal(pair.reader.get(control)?.text, "1");
  for (const p of [pair.producer, pair.plain]) {
    assert.ok(p.saw(control, 3, { text: "7" }));
    p.resync();
  }
  const sent = pair.producer.render(desc("7"));
  pair.same(sent, pair.plain.render(desc("7")));
  assert.deepEqual(counts(sent.ops), [1, 2, 4]);
  assert.deepEqual(pair.reader.get(control)!.props.get(PROPERTIES.edits.tag), { type: "count", value: 3 });
});

// ---- whom a site sends them to ----------------------------------------------------------------

/** A site whose answers this test's client reads, and that has nothing to log. */
const QUIET = { zstd: "raw", log: assert.fail } as const;

/** What a client that draws the vocabulary up to `level` asks for, or one that does not say. */
function accept(level: number | undefined): Record<string, string> {
  return { accept: `application/x-rweb-frame${level === undefined ? "" : `;level=${level}`}` };
}

/** A page of a list that holds `rows` orders, and goes on by `by` of them each time its button is clicked. */
function scrolling(rows: number, by = rows, route = "/") {
  const words = "w".repeat(200);
  return livePage<number>({
    route,
    start: () => 0,
    render: (from) => box({}, button({ key: "next", clickable: true }, text("next")), long(...range(from, from + rows).map((i) => order(i, words)))),
    on: { click: { next: (from) => from + by } },
  });
}

/** A client that keeps the operations it was sent, before its tree makes nodes of them. */
class Watching extends Client {
  readonly got: (readonly [number, number, number])[] = [];

  override async load(path: string): Promise<this> {
    this.watch();
    return super.load(path);
  }

  private watch(): void {
    const { tree, got } = this;
    const [snapshot, patch] = [tree.applySnapshot.bind(tree), tree.applyPatch.bind(tree)];
    tree.applySnapshot = (ops, limits) => (got.push(counts(ops)), snapshot(ops, limits));
    tree.applyPatch = (ops, limits) => (got.push(counts(ops)), patch(ops, limits));
  }
}

test("a live page sends templates to a client that knows them, as long as it is open, and to no other", async () => {
  const site = new Site([scrolling(4)], QUIET);
  for (const level of [undefined, TEMPLATES - 1, TEMPLATES, LEVEL + 1]) {
    const c = await new Watching(direct(site), accept(level)).load("/");
    await c.click("next");
    await c.click("next");
    await c.post(RESYNC);
    await c.click("next");
    const known = level !== undefined && level >= TEMPLATES;
    assert.deepEqual(c.batches, ["patch", "patch", "snapshot", "patch"]);
    // The page's own five nodes, and five for each row.
    const [whole, rows] = known ? [[1, 4, 5], [0, 4, 0]] : [[0, 0, 25], [0, 0, 20]];
    assert.deepEqual(c.got, [whole, rows, rows, whole, rows], `level ${level}`);
    // Whatever it was sent, it draws the same.
    assert.deepEqual(descOf(c.tree), scrolling(4).render(12));
  }
});

test("the patches of several renders go as the whole view when they stand for more, whatever the client knows", async () => {
  const clicks = async (level: number | undefined, by: number, n: number) => {
    const c = await new Watching(direct(new Site([scrolling(250, by)], QUIET)), accept(level)).load("/");
    const id = c.id("next");
    await c.post(events(...range(0, n).map(() => event.click(id))));
    // The page goes on from there.
    await c.click("next");
    assert.deepEqual(descOf(c.tree), scrolling(250, by).render(by * (n + 1)));
    return { batches: c.batches, got: c.got };
  };
  const [first, whole, rows] = [[1, 250, 5], [1, 250, 5], (n: number) => [0, n, 0]];
  for (const [by, n, batch] of [
    // One patch goes as it is, and so do two that stand for less than the page.
    [250, 1, "patch"],
    [110, 2, "patch"],
    // These stand for more than the page, and with templates take less than it does.
    [250, 2, "snapshot"],
  ] as const) {
    const [plain, known] = [await clicks(undefined, by, n), await clicks(TEMPLATES, by, n)];
    assert.deepEqual(plain.batches, [batch, "patch"], `${n} times ${by}`);
    assert.deepEqual(known.batches, plain.batches, `${n} times ${by}`);
    // A snapshot declares anew; a patch uses what was declared before it.
    assert.deepEqual(known.got, [first, batch === "patch" ? rows(by * n) : whole, rows(by)], `${n} times ${by}`);
  }
});

test("a page whose view and patches both pass the limit of a batch ends, and the log says why", async () => {
  const words = "w".repeat(1500);
  // Each click adds rows that take more than half of what a batch may be.
  const growing = livePage<number>({
    route: "/",
    start: () => 0,
    render: (rows) => box({}, button({ key: "more", clickable: true }, text("more")), long(...range(0, rows).map((i) => order(i, words)))),
    on: { click: { more: (rows) => rows + 400 } },
  });
  for (const level of [undefined, TEMPLATES]) {
    const logged: string[] = [];
    const site = new Site([growing], { zstd: "raw", log: (line) => logged.push(line), limits: { ...DEFAULT_LIMITS, maxBatchBytes: 1 << 20 } });
    // One such patch goes down.
    const one = await new Watching(direct(site), accept(level)).load("/");
    assert.equal(await one.click("more"), "quiet");
    assert.deepEqual([one.batches, logged], [["patch"], []], `level ${level}`);
    // Two in one request come to more than a browser takes, however short templates make them, and
    // so does the whole view.
    const c = await new Watching(direct(site), accept(level)).load("/");
    const more = c.id("more");
    assert.deepEqual(await c.post(events(event.click(more), event.click(more))), { why: 0, message: "the page failed on its server" }, `level ${level}`);
    assert.deepEqual(c.batches, []);
    assert.equal(logged.length, 1, logged.join("\n"));
    assert.match(logged[0]!, /its view cannot be sent whole: ViewError: batch_too_large/);
  }
});

test("the length of the whole view is counted without making one", async () => {
  // After two renders for one request, every row says why it came back: the whole view would be
  // with other templates then than those the client has. The patches are long enough to be held
  // against it, and shorter.
  const words = "w".repeat(200);
  const live = livePage<number>({
    route: "/",
    start: () => 0,
    render: (from) => {
      const rows = range(from, from + 250).map((i) => order(i, words, i < 200 ? undefined : "The box was crushed."));
      return box({}, button({ key: "next", clickable: true }, text("next")), long(...rows));
    },
    on: { click: { next: (from) => from + 110 } },
  });
  const c = await new Watching(direct(new Site([live], QUIET)), accept(TEMPLATES)).load("/");
  const next = c.id("next");
  await c.post(events(event.click(next), event.click(next)));
  await c.click("next");
  assert.deepEqual(c.batches, ["patch", "patch"]);
  assert.deepEqual(c.got, [[2, 250, 5], [0, 220, 0], [0, 110, 0]]);
  assert.deepEqual([...c.tree.templates.keys()], [1, 2]);
  assert.deepEqual(descOf(c.tree), live.render(330));
});

test("a page without logic, and one that is fetched ahead, are for the client that asks", async () => {
  const rows = () => long(...range(0, 5).map((i) => order(i)));
  const shell = ShellAssets.fromFiles([["boot.js", new Uint8Array([1])]]);
  const site = new Site([scrolling(5, 5, "/live"), { route: "/plain", render: rows }], { ...QUIET, shell });
  const get = async (path: string, headers: Record<string, string>) => (await site.answer(siteRequest({ method: "GET", path, headers: { host: HOST, ...headers } }))).body;
  const templates = (batch: Uint8Array) => counts(decodeOps(batch)).slice(0, 2);
  const frame = async (path: string, level: number | undefined, more: Record<string, string> = {}) =>
    templates(decodeStream(await get(path, { ...accept(level), ...more })).frames.find((f) => f.kind === 0x42)!.payload);
  for (const [path, more] of [["/plain", {}], ["/plain", { "x-rweb-mode": "frame" }], ["/live", { "x-rweb-mode": "frame" }]] as const) {
    assert.deepEqual(await frame(path, undefined, more), [0, 0], path);
    assert.deepEqual(await frame(path, TEMPLATES - 1, more), [0, 0], path);
    assert.deepEqual(await frame(path, TEMPLATES, more), [1, 5], path);
  }
  // The frame in a page's HTML is for the shell that reads it, which has said nothing yet.
  const html = new TextDecoder().decode(await get("/live", { accept: `text/html, application/x-rweb-frame;level=${LEVEL};q=0.5` }));
  const boot = /id="rweb-boot">([^<]*)</.exec(html)![1]!;
  assert.deepEqual(templates(new Uint8Array(Buffer.from((JSON.parse(boot) as { frame: string }).frame, "base64url"))), [0, 0]);
});

test("a client that says all it reads gets each page in the newest form of it", async () => {
  const read = () => article({}, rule({}));
  const site = new Site([
    { route: "/rows", render: () => long(...range(0, 5).map((i) => order(i))) },
    scrolling(5, 5, "/live"),
    contentPage({ route: "/read", content: read }),
    scenePage({ route: "/scene", scene: () => ({ camera: { fov_y: 45, eye: [0, 1, 3] } }), describe: read }),
  ], QUIET);
  for (const more of ["", ";frames=plain"]) {
    const kinds = more === "" ? [KIND.FIRST_FRAME_ZSTD, KIND.CONTENT_ZSTD, KIND.SCENE_DESC_ZSTD] : [KIND.FIRST_FRAME, KIND.CONTENT, KIND.SCENE_DESC];
    const second = async (path: string) => decodeStream((await site.answer(siteRequest({ method: "GET", path, headers: { host: HOST, accept: `application/x-rweb-frame;level=${LEVEL};scene=${SCENE_VERSION}${more}` } }))).body).frames[1]!;
    for (const path of ["/rows", "/live"]) {
      const { kind, payload } = await second(path);
      assert.equal(kind, kinds[0], path);
      assert.deepEqual(counts(decodeOps(payload)).slice(0, 2), [1, 5], path);
    }
    assert.deepEqual([(await second("/read")).kind, (await second("/scene")).kind], kinds.slice(1));
  }
});
