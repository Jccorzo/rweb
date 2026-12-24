// How a producer sends the rows of long lists to a reader that knows templates (`docs/VIEW.md`,
// section 20): what is the same in many of them once, and of each what is its own.
//
// A producer makes its batch as for any reader, of plain operations, and then has some of them
// said shorter here. What a reader writes out is the batch as it was, operation for operation:
// the same nodes, with the same ids, in the same places. So nothing else about a producer or a
// reader depends on whether this was done.
//
// Which rows share a template is a rule, the same in every producer, so that the same batches in
// the same order give the same bytes. A row is a `row` of a list that the batch creates, with all
// that it holds. Two rows are alike when they have the same elements in the same places, and each
// node of one has the same properties set as that node of the other, whatever the values are and
// whatever the texts say. The rows of a batch that are alike, a kind at a time, in the order of
// the first of each:
//
// 1. A row that is a use of a template the reader has is sent as that, and of several as a use of
//    the first: each one of a kind has the holes of those before it and more, so that one says
//    the most of the row by itself.
// 2. The rows left get one new template: it says what is the same in all of them and in the last
//    template of their kind, and has a hole for all else. So what differed once has a hole from
//    then on, and a kind has at most one template more than its rows have places to differ in.
// 3. They get it only if there are two of them, or a template of their kind before it. And only
//    if it pays: if its record and those of its uses take fewer bytes than the rows did, counted
//    before anything compresses them. If not, these rows stay as they were.
//
// Rows past a bound on templates (`Limits.maxTemplates` and those after it) stay as they were too.
// In the rows that do, the rows of the lists that they hold are then looked at the same way, those
// in all of them together. Only a row with too many nodes, or with a text or a value that is too
// long, is of no kind: the rows in it are looked at with those around it.
//
// A row is taken as far as the ids of its nodes count up by one, since a use gives no others. What
// it has after that stays as it was, but for the rows that begin there, in whichever list: they are
// looked at with those around the row.
//
// So a batch is never larger than it was.

import type { Limits } from "./limits.js";
import { entryLength, opLength, type Op } from "./ops.js";
import type { NodeKind } from "./tags.js";
import { addNode, ofAlike, valuesIn, type Attach, type Flat, type Given, type Template } from "./template.js";
import type { HoleValue, Value } from "./values.js";
import { ELEMENTS } from "./vocab.js";
import { utf8Length } from "./wire.js";

/** The kind of rows a template is for: `Flat.shape`, as the key of a map. */
type Kind = string;

/** The places of operations in a batch: from the first to before the last. */
type Range = readonly [number, number];

/** A row that a batch creates, with all that it holds. */
interface Row {
  /** The places of its operations in the batch. */
  readonly ops: Range;
  /** How many bytes they take. */
  readonly bytes: number;
  /** The id of its first node. The others have those after it. */
  readonly first: number;
  readonly attach: Attach;
  readonly shape: readonly number[];
  /** What its nodes have (`Flat.given`). */
  readonly given: readonly Given[];
}

/** The templates a producer declared to its reader since the last snapshot, for the rows of the page's lists: their ids count up from 1. */
export class RowTemplates {
  private readonly declared: { readonly kind: Kind; readonly template: Template }[] = [];

  /** The reader has none any more: the next batch is a snapshot. */
  forget(): void {
    this.declared.length = 0;
  }

  /** The batch `ops`, with the rows it creates as uses of templates where that is shorter, after the templates it declares for them. */
  shorten(ops: readonly Op[], limits: Limits): readonly Op[] {
    const before = this.declared.length;
    const uses: [Range, Op][] = [];
    for (let look: Range[] = [[0, ops.length]]; look.length > 0; ) {
      const plain: Range[] = [];
      for (const [kind, rows] of kinds(ops, look, limits)) this.send(kind, rows, limits, uses, plain);
      // Past the operation that makes the row itself.
      look = plain.map(([start, end]): Range => [start + 1, end]).sort(([a], [b]) => a - b);
    }
    if (uses.length === 0) return ops;
    uses.sort(([a], [b]) => a[0] - b[0]);
    const out: Op[] = this.declared.slice(before).map(({ template }, i) => ({ op: "template", id: before + i + 1, template }));
    let at = 0;
    for (const [[start, end], use] of uses) {
      for (; at < start; at++) out.push(ops[at]!);
      out.push(use);
      at = end;
    }
    for (; at < ops.length; at++) out.push(ops[at]!);
    return out;
  }

  /** Decides how `rows`, all of the kind `kind`, are sent: each goes into `uses`, with where it was, or its place into `plain`. */
  private send(kind: Kind, rows: readonly Row[], limits: Limits, uses: [Range, Op][], plain: Range[]): void {
    const known = this.declared.flatMap((d, i) => (d.kind === kind ? [{ id: i + 1, template: d.template }] : []));
    const left: Row[] = [];
    for (const row of rows) {
      const use = asKnown(row, known, limits);
      if (use !== undefined && opLength(use) < row.bytes) uses.push([row.ops, use]);
      else left.push(row);
    }
    const made = this.newTemplate(left, known.at(-1)?.template, limits);
    if (made !== undefined) this.declared.push({ kind, template: made.template });
    left.forEach((row, i) => {
      if (made === undefined) plain.push(row.ops);
      else uses.push([row.ops, made.uses[i]!]);
    });
  }

  /** The next template, for `rows`, which are of the kind whose last template is `last`, and what each is as a use of it. `undefined` when they do not get one, or there are none. */
  private newTemplate(rows: readonly Row[], last: Template | undefined, limits: Limits): { readonly template: Template; readonly uses: readonly Op[] } | undefined {
    const [one] = rows;
    const shared = rows.length > 1 || last !== undefined;
    if (one === undefined || !shared || this.declared.length >= limits.maxTemplates) return undefined;
    const id = this.declared.length + 1;
    const template = ofAlike(one.shape, rows.map((row) => row.given), last, limits);
    if (template === undefined) return undefined;
    const uses: Op[] = [];
    for (const row of rows) {
      const values = valuesIn(template, row.given, limits);
      if (values === undefined) return undefined;
      uses.push(asUse(row, id, values));
    }
    const bytes = uses.reduce((n, use) => n + opLength(use), opLength({ op: "template", id, template }));
    return bytes < rows.reduce((n, row) => n + row.bytes, 0) ? { template, uses } : undefined;
  }
}

/** What `row` is as a use of the first of `known` that it is a use of. */
function asKnown(row: Row, known: readonly { readonly id: number; readonly template: Template }[], limits: Limits): Op | undefined {
  for (const { id, template } of known) {
    const values = valuesIn(template, row.given, limits);
    if (values !== undefined) return asUse(row, id, values);
  }
  return undefined;
}

/** The use of template `template` that `row` is when `values` fill its holes. */
function asUse({ first, attach }: Row, template: number, values: readonly HoleValue[]): Op {
  return { op: "use_template", template, first, attach, values };
}

/** The rows created in the places `look` of `ops`, but for those another of them holds, by their kinds, in the order of the first of each. The places are in the order of the batch. */
function kinds(ops: readonly Op[], look: readonly Range[], limits: Limits): Map<Kind, Row[]> {
  const kinds = new Map<Kind, Row[]>();
  for (const [start, end] of look) {
    for (let at = start; at < end; ) {
      const row = rowAt(ops, at, end, limits);
      if (row === undefined) {
        at += 1;
        continue;
      }
      const kind = row.shape.join();
      const alike = kinds.get(kind);
      if (alike === undefined) kinds.set(kind, [row]);
      else alike.push(row);
      at = row.ops[1];
    }
  }
  return kinds;
}

/**
 * The row that starts with the operation `at` of `ops`, which end before `most`. `undefined` when
 * none does, or one past the bounds on a template.
 *
 * It is made as a use writes it out (`docs/VIEW.md`, section 7): each node in document order, its
 * id the one after that of the node before, by its `create`, a `set` if it has properties, a
 * `text` if it has one that is not empty, and the `insert` that puts it last under a node above.
 */
function rowAt(ops: readonly Op[], at: number, most: number, limits: Limits): Row | undefined {
  const flat: Flat = { shape: [], given: [] };
  /** The depth of each of its nodes, and how many children it has so far. */
  const nodes: { readonly depth: number; children: number }[] = [];
  let top: MadeNode | undefined;
  let end = at;
  for (let node = nodeAt(ops, end, most); node !== undefined; node = nodeAt(ops, end, most)) {
    let depth = 0;
    if (top === undefined) {
      if (node.kind.element !== ELEMENTS.row.tag) return undefined;
      top = node;
    } else {
      const above = nodes[node.attach.parent - top.id];
      // Anything else is no node of this row.
      if (node.id !== top.id + nodes.length || above === undefined) break;
      if (above.children !== node.attach.index) return undefined;
      above.children += 1;
      depth = above.depth + 1;
    }
    if (nodes.length === limits.maxTemplateNodes || node.longest > limits.maxHoleBytes || node.props === undefined) return undefined;
    nodes.push({ depth, children: 0 });
    addNode(flat, depth, node.kind, node.text, node.props);
    end = node.end;
  }
  if (top === undefined) return undefined;
  let bytes = 0;
  for (let i = at; i < end; i++) bytes += opLength(ops[i]!);
  return { ops: [at, end], bytes, first: top.id, attach: top.attach, ...flat };
}

/** A node as the operations of a batch make it. */
interface MadeNode {
  readonly id: number;
  readonly kind: NodeKind;
  /** Its properties; `undefined` when one is bytes that this vocabulary knows no value for. */
  readonly props: readonly (readonly [number, Value])[] | undefined;
  /** The length of its longest text or value, in bytes. */
  readonly longest: number;
  readonly text: string;
  readonly attach: { readonly parent: number; readonly index: number };
  /** The place of the operation after those that make it. */
  readonly end: number;
}

/** The node that the operations of `ops` from `at` on, and before `most`, make, if they make one. */
function nodeAt(ops: readonly Op[], at: number, most: number): MadeNode | undefined {
  const next = () => (at < most ? ops[at] : undefined);
  const create = next();
  if (create?.op !== "create") return undefined;
  const { id, element, fallback } = create;
  at += 1;
  const set = next();
  const has = set?.op === "set" && set.id === id ? set.props : undefined;
  if (has !== undefined) at += 1;
  const says = next();
  const text = says?.op === "text" && says.id === id ? says.text : undefined;
  if (text !== undefined) at += 1;
  const insert = next();
  if (insert?.op !== "insert" || insert.child !== id) return undefined;
  const props: (readonly [number, Value])[] = [];
  for (const p of has ?? []) if ("value" in p) props.push([p.tag, p.value]);
  return {
    id,
    kind: { element, fallback },
    props: props.length === (has?.length ?? 0) ? props : undefined,
    longest: Math.max(utf8Length(text ?? ""), ...(has ?? []).map(entryLength)),
    text: text ?? "",
    attach: { parent: insert.parent, index: insert.index },
    end: at + 1,
  };
}
