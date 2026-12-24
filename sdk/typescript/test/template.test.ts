// Templates (`docs/VIEW.md`, section 20): a use is the nodes it stands for, a tree's templates last
// until its next snapshot and a refused batch adds none, what a tree refuses and where, the bounds,
// those on what the uses write out among them, and the template a set of described nodes shares.

import assert from "node:assert/strict";
import { test } from "node:test";

import type { Desc } from "../src/build.js";
import { box, button, link_box, list, list_rest, row, text, text_input } from "../src/elements.js";
import { ViewError } from "../src/errors.js";
import { treeHtml } from "../src/html.js";
import { DEFAULT_LIMITS, type Limits } from "../src/limits.js";
import { encodeOps, opLength } from "../src/ops.js";
import { Template, type TemplateNode } from "../src/template.js";
import { dump, formatOp, parseOp, parseOps } from "../src/text.js";
import { Tree } from "../src/tree.js";
import { ELEMENTS, PROPERTIES } from "../src/vocab.js";
import { decodeOps } from "./client.js";
import { descOf } from "./trees.js";

/** A page with a list of 100 rows that holds two of them, each a use of a template. */
const PAGE = `
create 1 box
root 1
create 2 list fallback=box
set 2 total_rows=100 row_height=20
insert 1 0 2
create 3 list_rest fallback=box
insert 2 0 3
template 1 3 0:row fallback=box gap=4px row_index=$1 1:link_box fallback=box href=$2 2:text $3
use_template 1 10 2 0 7 url:"/orders/7" "Order 7"
use_template 1 13 2 1 9 url:"/orders/9" "Order 9"`;

/** The same page, each row sent by itself. */
const PLAIN = `
create 1 box
root 1
create 2 list fallback=box
set 2 total_rows=100 row_height=20
insert 1 0 2
create 3 list_rest fallback=box
insert 2 0 3
create 10 row fallback=box
set 10 gap=4px row_index=7
insert 2 0 10
create 11 link_box fallback=box
set 11 href="/orders/7"
insert 10 0 11
create 12 text
text 12 "Order 7"
insert 11 0 12
create 13 row fallback=box
set 13 gap=4px row_index=9
insert 2 1 13
create 14 link_box fallback=box
set 14 href="/orders/9"
insert 13 0 14
create 15 text
text 15 "Order 9"
insert 14 0 15`;

function bytes(lines: string): Uint8Array {
  return encodeOps(parseOps(lines));
}

function snapshot(lines: string): Tree {
  const t = new Tree();
  t.applySnapshot(parseOps(lines));
  return t;
}

/** The page after the patch `lines`. */
function patched(lines: string, limits: Partial<Limits> = {}, page = snapshot(PAGE)): Tree {
  page.applyPatch(parseOps(lines), { ...DEFAULT_LIMITS, ...limits });
  return page;
}

/** That the patch `lines` of the page is refused as `code`, at byte `inside` of its record `record`, and leaves the page and its templates as they were. */
function refused(lines: string, record: number, code: string, inside = 0, limits: Partial<Limits> = {}, page = snapshot(PAGE)): ViewError {
  const [before, had] = [dump(page), [...page.templates]];
  const ops = parseOps(lines);
  let refusal: unknown;
  assert.throws(
    () => page.applyPatch(ops, { ...DEFAULT_LIMITS, ...limits }),
    (e: unknown) => {
      refusal = e;
      return true;
    },
    lines,
  );
  assert.ok(refusal instanceof ViewError, String(refusal));
  assert.equal(refusal.code, code, `${lines}: ${refusal.message}`);
  assert.equal(refusal.offset, encodeOps(ops.slice(0, record)).length + inside, `${lines}: ${refusal.message}`);
  assert.equal(dump(page), before, lines);
  assert.deepEqual([...page.templates], had, lines);
  return refusal;
}

// ---- what a use is --------------------------------------------------------------------------

test("a use is the nodes it stands for", () => {
  const [page, plain] = [snapshot(PAGE), snapshot(PLAIN)];
  assert.equal(dump(page), dump(plain));
  assert.equal(treeHtml(page), treeHtml(plain));
  assert.ok(bytes(PAGE).length < bytes(PLAIN).length);
  // Its one encoding is that of the tree, which knows of no template.
  assert.deepEqual(page.snapshotOps(), plain.snapshotOps());
  assert.deepEqual([[...page.templates.keys()], [...plain.templates.keys()]], [[1], []]);
  // The bytes read back as they were written.
  assert.deepEqual(decodeOps(bytes(PAGE)).map(formatOp), PAGE.trim().split("\n"));
  // A node of a use is changed by its id like any other.
  assert.match(dump(patched('text 12 "seven"\nremove 13')), /10 row fallback=box gap=4px row_index=7\n {6}11 link_box fallback=box href="\/orders\/7"\n {8}12 text "seven"\n {4}3 list_rest/);
});

test("a tree keeps its templates until its next snapshot", () => {
  const useOf1 = 'use_template 1 20 2 2 11 url:"/orders/11" "Order 11"';
  const t = patched(`template 2 0 0:box\n${useOf1}`);
  assert.deepEqual([...t.templates.keys()], [1, 2]);
  assert.equal(t.get(22)!.text, "Order 11");
  // A copy has them too, and what is declared to the one is not to the other.
  const copy = t.clone();
  patched("template 3 0 0:box", {}, copy);
  assert.deepEqual([[...t.templates.keys()], [...copy.templates.keys()]], [[1, 2], [1, 2, 3]]);
  // The page again, with no template: the uses of the first are refused, and its id is free.
  t.applySnapshot(parseOps(PLAIN));
  assert.equal(t.templates.size, 0);
  refused(useOf1, 0, "no_such_template", 0, {}, t);
  assert.equal(patched("template 1 0 0:box\nuse_template 1 20 1 1", {}, t).get(20)!.kind.element, ELEMENTS.box.tag);
  // And a snapshot uses none but its own.
  const page = snapshot(PAGE);
  assert.throws(() => page.applySnapshot(parseOps('use_template 1 1 root 7 url:"/" ""')), /no_such_template/);
  assert.deepEqual([dump(page), [...page.templates.keys()]], [dump(snapshot(PAGE)), [1]]);
  page.applySnapshot(parseOps("template 1 0 0:box\nuse_template 1 1 root"));
  assert.deepEqual([dump(page), [...page.templates.keys()]], ["1 box\n", [1]]);
});

test("a refused batch adds no template", () => {
  const two = 'template 2 1 0:text $1\nuse_template 2 20 1 1 "two"';
  // Refused at its last operation, at its end, and at its last template.
  refused(`${two}\nremove 99`, 2, "no_such_node");
  refused(`${two}\ncreate 30 box`, 3, "unattached");
  refused(`${two}\ntemplate 1 0 0:box`, 2, "template_exists");
  refused('use_template 2 20 1 1 "two"', 0, "no_such_template");
  // Its id is still free, for another.
  const page = snapshot(PAGE);
  refused(`${two}\nremove 99`, 2, "no_such_node", 0, {}, page);
  assert.deepEqual([...patched("template 2 0 0:box\nuse_template 2 20 1 1", {}, page).templates.keys()], [1, 2]);
  // A refused snapshot leaves the last tree, and its templates.
  assert.throws(() => page.applySnapshot(parseOps("template 1 0 0:box\ntemplate 5 0 0:box\nuse_template 1 1 root\nremove 9")), /no_such_node/);
  assert.deepEqual([[...page.templates.keys()], page.templates.get(1)!.nodes.length], [[1, 2], 3]);
});

// ---- what is refused ------------------------------------------------------------------------

test("a use that does not fit its template is refused", () => {
  refused("use_template 2 20 1 0\ntemplate 2 0 0:box", 0, "no_such_template");
  refused("template 2 0 0:box\ntemplate 2 0 0:box", 1, "template_exists");
  for (const values of ["", "7", '7 url:"/"', '7 url:"/" "a" "b"']) refused(`use_template 1 20 2 0 ${values}`, 0, "hole_count");
  for (const values of [
    '"7" url:"/" "a"',
    'enum:7 url:"/" "a"',
    'true url:"/" "a"',
    '7px url:"/" "a"',
    '#00000007 url:"/" "a"',
    '7 "/" "a"',
    '7 url:"/" url:"a"',
    '7 url:"/" 8',
  ]) {
    refused(`use_template 1 20 2 0 ${values}`, 0, "hole_mistyped");
  }
});

test("a value that is none of the type it says is refused where it is", () => {
  const use = (value: object) => () => snapshot(PAGE).applyPatch([{ op: "use_template", template: 1, first: 20, attach: { parent: 2, index: 0 }, values: [value as never] }]);
  // After the record's tag and length, the template, the first node's id, its parent and its index: the type's byte.
  for (const [value, code, offset] of [
    [{ type: "url", value: "a:b" }, "bad_hole_value", 8],
    [{ type: "string", value: "\ud800" }, "invalid_utf8", 8],
    [{ type: "length", unit: 1, value: -1 }, "bad_hole_value", 7],
    [{ type: "length", unit: 1, value: Infinity }, "bad_hole_value", 7],
    [{ type: "length", unit: 9, value: -0 }, "bad_hole_value", 7],
  ] as const) {
    assert.throws(use(value), (e: unknown) => e instanceof ViewError && e.code === code && e.offset === offset, JSON.stringify(value));
  }
});

test("the nodes of a use are checked like any others, and the use is what is refused", () => {
  const use = (first: number, place: string, index: number) => `use_template 1 ${first} ${place} ${index} url:"/" "a"`;
  // Their ids: in the tree, in the use before, removed in the batch, past the last there is.
  assert.equal(refused(use(2, "2 2", 11), 0, "id_in_use").node, 2);
  refused(use(9, "2 2", 11), 0, "id_in_use");
  refused(`${use(20, "2 2", 11)}\n${use(22, "2 3", 12)}`, 1, "id_in_use");
  refused(`remove 13\n${use(13, "2 1", 11)}`, 1, "id_reused");
  refused(use(0xffff_fffe, "2 2", 11), 0, "integer_too_large");
  assert.equal(patched(use(0xffff_fffd, "2 2", 11)).get(0xffff_ffff)!.text, "a");
  // Their place: no node, a text, themselves, past the end.
  refused(use(20, "99 0", 11), 0, "no_such_node");
  refused(use(20, "12 0", 11), 0, "not_container");
  refused(use(20, "20 0", 11), 0, "cycle");
  refused(use(20, "21 0", 11), 0, "no_such_node");
  refused(use(20, "2 4", 11), 0, "index_out_of_range");
  // What the tree may be, at the batch's end.
  refused(use(20, "1 0", 11), 1, "misplaced");
  refused(use(20, "2 2", 9), 1, "row_order");
  refused(use(20, "2 2", 100), 1, "row_outside");
  // What a node holds and needs, and what its values may be, at the use's record and not inside it.
  refused('template 2 0 0:box "a"\nuse_template 2 20 1 0', 1, "not_text");
  refused("template 2 0 0:text 1:box\nuse_template 2 20 1 0", 1, "not_container");
  refused("template 2 0 0:link_box\nuse_template 2 20 1 0", 2, "missing_property");
  refused("template 2 1 0:heading fallback=box heading_level=$1\nuse_template 2 20 1 0 7", 1, "out_of_range");
  refused(`template 2 1 0:box key=$1 gap=4px\nuse_template 2 20 1 0 "${"k".repeat(DEFAULT_LIMITS.maxValueBytes + 1)}"`, 1, "value_too_long");
  refused(use(20, "2 2", 11).replace('"/"', `"/${"k".repeat(DEFAULT_LIMITS.maxUrlBytes)}"`), 0, "url_too_long");
  refused(`template 2 1 0:text_input fallback=box $1\nuse_template 2 20 1 0 "${"k".repeat(9)}"`, 1, "input_too_long", 0, { maxInputBytes: 8 });
  // A template goes on from where its use is: as deep as a tree may be and no deeper.
  const deep = Array.from({ length: 64 }, (_, depth) => ` ${depth}:box`).join("");
  const stack = `template 2 0${deep}\nuse_template 2 100 1 1\nuse_template 2 200 163 0`;
  patched(stack, { maxDepth: 129 });
  assert.throws(() => patched(stack), /too_deep/);
});

test("what a reader does not know is as in a set", () => {
  const t = patched('template 2 4 0:box flow=$1 gap=$2 ?1001=x"00ff" ?1003=$3 1:text "in it" key=$4\nuse_template 2 20 1 1 enum:99 length:x"0900000041" "any" "k"');
  assert.match(dump(t), /\n {2}20 box\n {4}21 text key="k" "in it"\n/);
});

// ---- the bounds -----------------------------------------------------------------------------

/** That `limit` is exact for the patch `lines`: within it at `most`, and one below refused as `code` where `refused` says. */
function exact(lines: string, limit: keyof Limits, most: number, code: string, record: number, inside = 0): void {
  patched(lines, { [limit]: most });
  refused(lines, record, code, inside, { [limit]: most - 1 });
}

test("each bound on templates is exact", () => {
  // Every record here has its length in one byte: the template's id is at 2, how many holes at 3, then its nodes.
  const nodes = "template 2 0 0:box 1:text 1:box 2:text 1:text";
  exact(nodes, "maxTemplateNodes", 5, "too_many_template_nodes", 0, 4 + 4 * 4);
  // (The page has a template of 3 holes, declared before.)
  const holes = "template 2 4 0:box key=$1 label=$2 1:text $3 1:text $4";
  exact(holes, "maxTemplateHoles", 4, "too_many_holes", 0, 3);
  exact(holes, "maxTemplateBytes", bytes(holes).length - 2, "template_too_large", 0);
  // What is the same in every use has the bounds it has in a node, before there is one.
  const fixed = 'template 2 0 0:box key="four" 1:text "seven.." 1:link_box href="/u"';
  const at = (value: string) => Buffer.from(bytes(fixed)).indexOf(value);
  exact(fixed, "maxValueBytes", 4, "value_too_long", 0, at("four"));
  exact(fixed, "maxTextBytes", 7, "text_too_long", 0, at("seven.."));
  exact(fixed, "maxUrlBytes", 2, "url_too_long", 0, at("/u"));
  exact("template 2 0 0:box\ntemplate 3 0 0:box\ntemplate 4 0 0:box", "maxTemplates", 4, "too_many_templates", 2);
  const use = 'use_template 2 20 1 0 "four" "seven.."';
  exact(`template 2 2 0:box key=$1 1:text $2\n${use}`, "maxHoleBytes", 7, "hole_too_long", 1, Buffer.from(bytes(use)).indexOf("seven.."));
  // A use with more values than any template may have is refused before it is looked up.
  const many = `use_template 9 20 1 0 ${"true ".repeat(65)}`;
  refused(many, 0, "too_many_holes", bytes(many).length - 2);
  // A value of a type its property has not is found where it is, as a hole of a template has none.
  const raw = 'template 2 0 0:box bold=x"02"';
  refused(raw, 0, "bad_value", bytes(raw).length - 1);
});

test("a tree has no more templates by declaring them in turn", () => {
  const limits = { maxTemplates: 3 };
  const page = patched("template 3 0 0:box", limits, patched("template 2 0 0:box", limits));
  refused("template 4 0 0:box", 0, "too_many_templates", 0, limits, page);
  // A snapshot counts its own.
  page.applySnapshot(parseOps("template 4 0 0:box\ntemplate 5 0 0:box\ntemplate 6 0 0:box"), { ...DEFAULT_LIMITS, ...limits });
  assert.deepEqual([...page.templates.keys()], [4, 5, 6]);
});

test("what uses write out is bounded as what is sent", () => {
  const use = (n: number) => `use_template 1 ${20 + 3 * n} 2 ${n} ${11 + n} url:"/" "a"`;
  const batch = [2, 3, 4].map(use).join("\n");
  const page = patched(batch);
  // Each row is nine operations: the last use is the one that passes the limit.
  exact(batch, "maxOps", 27, "too_many_ops", 2);
  const written = page.snapshotOps().filter((op) => ("id" in op && op.id >= 20) || (op.op === "insert" && op.child >= 20));
  assert.equal(written.length, 27);
  exact(batch, "maxBatchBytes", written.reduce((n, op) => n + opLength(op), 0), "batch_too_large", 2);

  // A text of 64 KiB in each of 63 nodes: each use sends it once and stands for nearly 4 MiB.
  const long = "a".repeat(DEFAULT_LIMITS.maxHoleBytes);
  const uses = (n: number) => Array.from({ length: n }, (_, i) => `use_template 2 ${100 * i + 100} 1 0 "${long}"`).join("\n");
  const wide = `template 2 1 0:box${" 1:text $1".repeat(63)}`;
  const roomy = { maxTreeBytes: Infinity };
  assert.equal(patched(`${wide}\n${uses(4)}`, roomy).stringBytes, snapshot(PAGE).stringBytes + 4 * 63 * long.length);
  const { message } = refused(`${wide}\n${uses(200)}`, 5, "batch_too_large", 0, roomy);
  // It stopped at the first value that did not fit: it did not write the rest out to count it.
  const grown = Number(/is (\d+) bytes/.exec(message)![1]);
  assert.ok(grown <= DEFAULT_LIMITS.maxBatchBytes + long.length + 64, message);
  // The same of one node with the text in as many properties as fit in a template.
  const props = Array.from({ length: 9000 }, (_, i) => ` ?${1001 + 2 * i}=$1`).join("");
  const one = refused(`template 2 1 0:box${props}\nuse_template 2 100 1 0 "${long}"`, 1, "batch_too_large");
  assert.ok(Number(/is (\d+) bytes/.exec(one.message)![1]) <= DEFAULT_LIMITS.maxBatchBytes + long.length, one.message);
});

// ---- making them ----------------------------------------------------------------------------

/** A described row, as a page makes one. */
function order(row_index: number, href: string, words: string, bold: boolean): Desc {
  return row({ row_index, label: "an order" }, link_box({ href }, box({ bold }, text("Order"), text(words))));
}

test("what is described alike shares a template, and each is a use of it", () => {
  const rows = [order(3, "/a", "3", true), order(5, "/b", "5", true), order(6, "/c", "", true)];
  const template = Template.of(rows)!;
  // What is the same in all of them is said once; the rest has a hole each.
  assert.equal(
    formatOp({ op: "template", id: 1, template }),
    'template 1 3 0:row fallback=box label="an order" row_index=$1 1:link_box fallback=box href=$2 2:box bold=true 3:text "Order" 3:text $3',
  );
  assert.deepEqual(template.holes, ["count", "url", "string"]);
  const uses = rows.map((desc, index) => ({ op: "use_template", template: 1, first: 4 + 5 * index, attach: { parent: 1, index }, values: template.values(desc)! }) as const);
  assert.equal(formatOp(uses[2]!), 'use_template 1 14 1 2 6 url:"/c" ""');
  // The page that says so is the one that describes them.
  const t = snapshot("create 1 list fallback=box\nset 1 total_rows=9 row_height=20\nroot 1\ncreate 2 list_rest fallback=box\ninsert 1 0 2");
  t.applyPatch([{ op: "template", id: 1, template }, ...uses]);
  assert.deepEqual(descOf(t), list({ total_rows: 9, row_height: 20 }, ...rows, list_rest()));
});

test("what is not alike shares none", () => {
  const one = order(1, "/a", "1", true);
  const template = Template.of([one, order(2, "/b", "2", false)])!;
  // One is alike with itself: its template has no hole.
  const alone = Template.of([one])!;
  assert.deepEqual([alone.holes, alone.values(one)], [[], []]);
  const others: [string, Desc][] = [
    ["another element", row({ row_index: 1, label: "an order" }, box({ href: "/a" }, box({ bold: true }, text("Order"), text("1"))))],
    ["a property more", { ...one, props: { ...one.props, key: "k" } }],
    ["a property less", { ...one, props: { label: "an order" } }],
    ["a node less", row(one.props, link_box({ href: "/a" }, box({ bold: true }, text("Order"))))],
    ["a node more", row(one.props, ...(one.content as Desc[]), text(""))],
    ["a node elsewhere", row(one.props, link_box({ href: "/a" }, box({ bold: true }, text("Order")), text("1")))],
  ];
  for (const [what, other] of others) {
    assert.equal(Template.of([one, other]), undefined, what);
    assert.equal(template.values(other), undefined, what);
    assert.ok(Template.of([other, other]) !== undefined, what);
  }
  // A box that is said to hold a text is no node of any tree.
  assert.equal(Template.of([{ ...box(), content: "a" }]), undefined);
  assert.equal(Template.of([]), undefined);
  // What is the same in every use has to be so, a text that is empty too.
  for (const other of [order(2, "/a", "1", true), order(1, "/b", "1", true), order(1, "/a", "2", true), order(1, "/a", "1", false)]) {
    assert.equal(alone.values(other), undefined);
  }
  assert.equal(Template.of([order(1, "/a", "", true)])!.values(one), undefined);
});

test("nothing past the bounds shares one", () => {
  const rows = [order(1, "/a", "1", true), order(2, "/b", "2", false)];
  const template = Template.of(rows)!;
  const of = (limits: Partial<Limits>) => Template.of(rows, { ...DEFAULT_LIMITS, ...limits });
  const size = opLength({ op: "template", id: 0xffff_ffff, template }) - 2;
  for (const [limit, most] of [["maxTemplateNodes", 5], ["maxTemplateHoles", 4], ["maxTemplateBytes", size]] as const) {
    assert.deepEqual(of({ [limit]: most }), template, limit);
    assert.equal(of({ [limit]: most - 1 }), undefined, limit);
  }
  const long = order(1, "/a", "eleven byte", true);
  const values = (maxHoleBytes: number) => template.values(long, { ...DEFAULT_LIMITS, maxHoleBytes });
  assert.deepEqual([values(11) !== undefined, values(10)], [true, undefined]);
});

test("a hole in two places takes one value", () => {
  const node = (props: TemplateNode["props"]): TemplateNode => ({ depth: 0, element: ELEMENTS.box.tag, fallback: 0, props });
  const key = new Template([node([{ tag: PROPERTIES.key.tag, hole: 1 }]), { ...node([]), depth: 1, element: ELEMENTS.text.tag, text: { hole: 1 } }]);
  assert.deepEqual(key.values(box({ key: "a" }, text("a"))), [{ type: "string", value: "a" }]);
  assert.equal(key.values(box({ key: "a" }, text("b"))), undefined);
  // Of two enums, it is the same number.
  const both = new Template([node([{ tag: PROPERTIES.align.tag, hole: 1 }, { tag: PROPERTIES.justify.tag, hole: 1 }])]);
  assert.deepEqual(both.values(box({ align: "center", justify: "between" })), [{ type: "enum", value: 0 }]);
  assert.equal(both.values(box({ align: "center", justify: "center" })), undefined);
});

test("the count of a control is not described", () => {
  const template = Template.of([text_input("a", { name: "who", edits: 3 }), text_input("b", { name: "who" })])!;
  assert.equal(template.nodes[0]!.props.length, 1);
  assert.deepEqual(template.values(text_input("c", { name: "who", edits: 9 })), [{ type: "string", value: "c" }]);
  // A value that is none of its property is refused, as a render refuses it.
  assert.throws(() => Template.of([button({ clickable: "yes" as never })]), /bad_value/);
});

test("nodes that are no template make none", () => {
  const [KEY, CLICKABLE] = [PROPERTIES.key.tag, PROPERTIES.clickable.tag];
  const node = (depth: number, element: number = ELEMENTS.box.tag, props: TemplateNode["props"] = [], text?: TemplateNode["text"]): TemplateNode => ({ depth, element, fallback: 0, text, props });
  const cases: [string, string, TemplateNode[]][] = [
    ["none", "bad_template", []],
    ["a first one in another", "bad_template", [node(1)]],
    ["two first ones", "bad_template", [node(0), node(0)]],
    ["one two deeper", "bad_template", [node(0), node(2)]],
    ["no element", "zero_element", [node(0, 0)]],
    ["a hole no node has", "bad_template", [node(0, 1, [{ tag: KEY, hole: 2 }])]],
    ["as many as there are numbers", "bad_template", [node(0, 1, [{ tag: KEY, hole: 0xffff_ffff }])]],
    ["a hole of two types", "bad_template", [node(0, 1, [{ tag: KEY, hole: 1 }, { tag: CLICKABLE, hole: 1 }])]],
    ["hole 0", "hole_out_of_range", [node(0, 1, [{ tag: KEY, hole: 0 }])]],
    ["hole 0 for the text", "hole_out_of_range", [node(0, 2, [], { hole: 0 })]],
    ["a property twice", "properties_out_of_order", [node(0, 1, [{ tag: KEY, hole: 1 }, { tag: KEY, hole: 2 }])]],
    ["property 0", "properties_out_of_order", [node(0, 1, [{ tag: 0, hole: 1 }])]],
    ["a property a reader must know", "unknown_property", [node(0, 1, [{ tag: 2, hole: 1 }])]],
    ["a value of another type", "bad_value", [node(0, 1, [{ tag: KEY, value: { type: "bool", value: true } }])]],
  ];
  for (const [what, code, nodes] of cases) {
    assert.throws(() => new Template(nodes), (e: unknown) => e instanceof ViewError && e.code === code, what);
  }
  // One may be of an element this vocabulary does not have, with what to draw instead.
  assert.equal(formatOp({ op: "template", id: 1, template: new Template([{ ...node(0, 1040), fallback: ELEMENTS.box.tag }]) }), "template 1 0 0:?1040 fallback=box");
});

test("a text form that is no template or use is none", () => {
  for (const line of [
    "template",
    "template 1",
    "template 0 0 0:box",
    "template 1 0",
    "template 1 1 0:box",
    "template 1 0 0:text $1",
    "template 1 01 0:text $1",
    "template 1 1 0:text $01",
    "template 1 1 0:text $",
    "template 1 0 box",
    "template 1 0 :box",
    "template 1 0 1:box",
    "template 1 0 00:box",
    "template 1 0 0:nothing",
    'template 1 0 0:text "a" "b"',
    'template 1 0 0:text key="a" "b"',
    'template 1 0 0:text "b" fallback=box',
    "template 1 0 0:text fallback=box fallback=box",
    'template 1 0 0:box label="a" key="b"',
    'template 1 0 key="b"',
    "use_template 1 2",
    "use_template 1 2 3",
    "use_template 0 2 root",
    "use_template 1 0 root",
    "use_template 1 2 3 04",
    "use_template 1 2 root maybe",
    'use_template 1 2 root url:"a:b"',
    "use_template 1 2 root url:/a",
    "use_template 1 2 root enum:row",
    'use_template 1 2 root length:x"00"',
    "use_template 1 2 root 1em",
    "use_template 1 2 root #00",
  ]) {
    assert.throws(() => parseOp(line), ViewError, line);
  }
});
