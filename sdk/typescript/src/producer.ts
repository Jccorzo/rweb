// The producer (`docs/VIEW.md`, section 8): given the whole tree each render, it gives the
// batch that turns the last tree into it. The first render is a snapshot with ids in document
// order from 1, so two producers that start empty give the same first frame for the same
// description; later renders are patches, nodes matched among siblings by element and key.
// Every batch is applied to the producer's own tree, checked as a reader checks it, before it
// is handed out: a batch a reader would refuse is never written, and the error names the node.
// To a reader that knows templates it sends the rows of lists as uses of them (`rows.ts`).
// What the user did with a control is told to the producer (`saw`), so that a write to the
// control's value says which edit it is based on (section 14).

import { ViewError } from "./errors.js";
import type { ControlState } from "./events.js";
import { DEFAULT_LIMITS, type Limits } from "./limits.js";
import { encodeOps, opLength, type Op } from "./ops.js";
import { RowTemplates } from "./rows.js";
import { controlOf, kindOf, pushNodeOps, Tree, type NodeKind, type TreeNode } from "./tree.js";
import { sameValue, type Value } from "./values.js";
import { ELEMENTS, OPERATIONS, PROPERTIES } from "./vocab.js";
import { valuesOf, type Desc } from "./build.js";

const KEY = PROPERTIES.key.tag;
/** The count a control's writes are based on: the producer's to keep, never a description's. */
const EDITS = PROPERTIES.edits.tag;

/** Whether a batch builds a tree from empty or changes the last one (said by whatever carries it, never by its bytes). */
export type BatchKind = "snapshot" | "patch";

/** What a render produced. */
export interface Produced {
  readonly kind: BatchKind;
  readonly ops: readonly Op[];
  /** The batch's bytes. */
  readonly bytes: Uint8Array;
  /** How many bytes it takes in plain operations: what a reader makes of the templates in it. As many as `bytes` when it has none. */
  readonly plainLength: number;
}

function lengthOf(ops: readonly Op[]): number {
  return ops.reduce((n, op) => n + opLength(op), 0);
}

/** A described node, checked and with its values in their tree form. */
interface Spec {
  readonly kind: NodeKind;
  readonly props: Map<number, Value>;
  /** What it is matched by among its siblings, besides its element (`markOf`). */
  readonly mark: string | undefined;
  readonly children: Spec[] | undefined;
  readonly text: string | undefined;
  /** Where it is in the description, for messages. */
  readonly where: string;
}

function place(parent: string, index: number, key: string | undefined): string {
  const base = parent.replace(/ \(key .*\)$/, "");
  const at = base === "/" ? `/${index}` : `${base}/${index}`;
  return key === undefined ? at : `${at} (key ${JSON.stringify(key)})`;
}

/** Checks a description without recursion: elements, content, values, and no more nodes than a tree may hold. */
function check(desc: Desc, limits: Limits): Spec {
  let nodes = 0;
  const convert = (d: Desc, where: string): Spec => {
    nodes += 1;
    if (nodes > limits.maxNodes) {
      throw new ViewError("too_many_nodes", `the description has more than ${limits.maxNodes} nodes`, { where });
    }
    if (typeof d !== "object" || d === null || !Object.hasOwn(ELEMENTS, d.element)) {
      throw new ViewError("unknown_name", `not a node of a known element`, { where });
    }
    const e = ELEMENTS[d.element];
    const text = typeof d.content === "string";
    if ((e.content === "text") !== text || (!text && !Array.isArray(d.content))) {
      throw new ViewError("content_mismatch", `element \`${d.element}\` holds ${e.content}`, { where });
    }
    if (text && !(d.content as string).isWellFormed()) {
      throw new ViewError("invalid_utf8", "the text holds a lone surrogate, which UTF-8 cannot carry", { where });
    }
    let props: Map<number, Value>;
    try {
      props = valuesOf(d.props);
    } catch (err) {
      throw err instanceof ViewError ? err.at(where) : err;
    }
    const kind = kindOf(e.tag, 0);
    return {
      kind,
      props,
      mark: markOf(kind, props),
      children: text ? undefined : [],
      text: text ? (d.content as string) : undefined,
      where,
    };
  };
  const root = convert(desc, desc.props?.key !== undefined ? `/ (key ${JSON.stringify(desc.props.key)})` : "/");
  const stack: [Desc, Spec][] = [[desc, root]];
  while (stack.length > 0) {
    const [d, s] = stack.pop()!;
    if (s.children === undefined) continue;
    const kids = d.content as readonly Desc[];
    for (let i = 0; i < kids.length; i++) {
      const kid = kids[i]!;
      const spec = convert(kid, place(s.where, i, typeof kid?.props?.key === "string" ? kid.props.key : undefined));
      s.children.push(spec);
      stack.push([kid, spec]);
    }
  }
  return root;
}

/** The edit count node `node`'s control was last seen at (0 for one never heard of). */
export function editsOf(node: TreeNode): number {
  const v = node.props.get(EDITS);
  return v?.type === "count" ? v.value : 0;
}

/** The producer's state: the tree its last batch left (what a reader that applied every batch holds), what readers reported since, and the next id. */
export class Producer {
  private current = new Tree();
  private nextId = 1;
  private resyncNext = false;
  /** What `saw` changed in the tree since the last batch, by node: the next batch starts with it, so the reader's tree stays this one. */
  private readonly seen = new Map<number, readonly Op[]>();
  /** What the reader has of the rows' templates; `undefined` when it knows none. */
  private readonly rows: RowTemplates | undefined;

  /**
   * One for a reader with the limits `limits` that knows the vocabulary up to `level`, 0 for one
   * that did not say: that one gets every batch in the operations a reader of any level takes.
   * From level 7 on, the rows its batches create under a list go as uses of templates where that
   * is shorter (`docs/VIEW.md`, section 20), and what the reader makes of them is the same: the
   * same nodes, with the same ids.
   */
  constructor(
    private readonly limits: Limits = DEFAULT_LIMITS,
    level = 0,
  ) {
    this.rows = level >= OPERATIONS.template.level ? new RowTemplates() : undefined;
  }

  /** The tree as its last batch left it. */
  get tree(): Tree {
    return this.current;
  }

  /** Makes the next render a snapshot of the whole tree (for a reader that refused a batch and no longer follows). Nodes are still matched first, so one that stays keeps its id. */
  resync(): void {
    this.resyncNext = true;
  }

  /**
   * Takes in the state the user gave control `id`, at edit count `edits`, from an event
   * (`docs/VIEW.md`, section 8): the next render is matched against it, so a description that
   * keeps the user's value writes nothing, and one that differs writes the difference, based on
   * this count. Says whether it was taken: a report no newer than the last changes nothing, nor
   * does one about a node that is not such a control.
   */
  saw(id: number, edits: number, state: ControlState): boolean {
    const node = this.current.get(id);
    if (node === undefined || edits <= editsOf(node)) return false;
    const count = { tag: EDITS, value: { type: "count", value: edits } } as const;
    const ops: Op[] = [];
    switch (controlOf(node.kind.element)) {
      case "text":
        if (typeof state === "boolean" || !("text" in state)) return false;
        ops.push({ op: "text", id, text: state.text }, { op: "set", id, props: [count] });
        break;
      case "check":
        if (typeof state !== "boolean") return false;
        ops.push({ op: "set", id, props: [{ tag: PROPERTIES.checked.tag, value: { type: "bool", value: state } }, count] });
        break;
      case "choice": {
        if (typeof state === "boolean" || !("chosen" in state)) return false;
        const tag = PROPERTIES.value.tag;
        if (state.chosen === undefined) ops.push({ op: "clear", id, tags: [tag] }, { op: "set", id, props: [count] });
        else ops.push({ op: "set", id, props: [{ tag, value: { type: "string", value: state.chosen } }, count] });
        break;
      }
      default:
        return false;
    }
    this.current.applyPatch(ops, this.limits);
    this.seen.set(id, ops);
    return true;
  }

  /** The batch that turns the last tree into `desc`: a snapshot the first time (and after a failed first render), a patch after; an unchanged tree gives an empty patch. On a refusal nothing changes and the error names the node. */
  render(desc: Desc): Produced {
    const spec = check(desc, this.limits);
    const kind: BatchKind = this.current.root === 0 ? "snapshot" : "patch";
    const next = { n: this.nextId };
    const where = new Map<number, string>();
    const ops = diff(this.current, spec, next, where);
    try {
      if (kind === "snapshot") this.current.applySnapshot(ops, this.limits);
      else this.current.applyPatch(ops, this.limits);
    } catch (err) {
      if (err instanceof ViewError && err.node !== undefined && where.has(err.node)) throw err.at(where.get(err.node)!);
      throw err;
    }
    this.nextId = next.n;
    const seen = [...this.seen.values()].flat();
    this.seen.clear();
    return this.resyncNext ? this.snapshot() : this.send(kind, [...seen, ...ops]);
  }

  /**
   * The tree as it is, as a snapshot: what a reader that no longer follows needs.
   *
   * It has to be sent. To a reader that knows templates, the batches after it use those that it
   * declares and no others, so one that did not get it shows wrong values or refuses them.
   * `snapshotLength` says how long it is, in plain operations, and changes nothing.
   */
  snapshot(): Produced {
    this.resyncNext = false;
    const ops = this.current.snapshotOps();
    const total = lengthOf(ops);
    if (total > this.limits.maxBatchBytes) {
      throw new ViewError("batch_too_large", `the page's snapshot is ${total} bytes, over the limit of ${this.limits.maxBatchBytes}`);
    }
    return this.send("snapshot", ops);
  }

  /** How many bytes a snapshot of the tree as it is takes in plain operations (`Produced.plainLength`). */
  get snapshotLength(): number {
    return lengthOf(this.current.snapshotOps());
  }

  /** The batch `ops`, which the tree has taken, as its reader gets it. */
  private send(kind: BatchKind, ops: readonly Op[]): Produced {
    if (kind === "snapshot") this.rows?.forget();
    const sent = this.rows?.shorten(ops, this.limits) ?? ops;
    const bytes = encodeOps(sent);
    return { kind, ops: sent, bytes, plainLength: sent === ops ? bytes.length : lengthOf(ops) };
  }
}

/** The snapshot bytes of `desc`: what a producer that has sent nothing writes for it. */
export function snapshot(desc: Desc, limits: Limits = DEFAULT_LIMITS): Uint8Array {
  return new Producer(limits).render(desc).bytes;
}

function alloc(next: { n: number }, where: string): number {
  if (next.n > 0xffff_ffff) throw new ViewError("ids_exhausted", "every node id was used", { where });
  return next.n++;
}

type Attach = { root: true } | { root: false; parent: number; index: number };

/** Appends the operations that create `spec` with fresh ids (in document order) and attach it; returns its id. */
function create(ops: Op[], spec: Spec, attach: Attach, next: { n: number }, where: Map<number, string>): number {
  let first = 0;
  const stack: [Spec, Attach][] = [[spec, attach]];
  while (stack.length > 0) {
    const [s, at] = stack.pop()!;
    const id = alloc(next, s.where);
    if (first === 0) first = id;
    where.set(id, s.where);
    pushNodeOps(ops, id, s.kind, s.props, s.text);
    ops.push(at.root ? { op: "root", id } : { op: "insert", parent: at.parent, index: at.index, child: id });
    const kids = s.children ?? [];
    for (let i = kids.length - 1; i >= 0; i--) stack.push([kids[i]!, { root: false, parent: id, index: i }]);
  }
  return first;
}

/**
 * What a node is matched by among its siblings, besides its element: its author's key, else for a
 * row which row it is, so the rows a list goes on holding stay the same nodes when it takes in
 * others.
 */
function markOf(kind: NodeKind, props: ReadonlyMap<number, Value>): string | undefined {
  const key = props.get(KEY);
  if (key?.type === "string") return `key ${key.value}`;
  const index = kind.element === ELEMENTS.row.tag ? props.get(PROPERTIES.row_index.tag) : undefined;
  return index?.type === "count" ? `row ${index.value}` : undefined;
}

/** Whether a node of the last tree is the same node as `spec`: the same element and the same mark (or both without one). */
function same(node: TreeNode, spec: Spec): boolean {
  return node.kind.element === spec.kind.element && node.kind.fallback === spec.kind.fallback && markOf(node.kind, node.props) === spec.mark;
}

/** The operations that turn `tree` into `spec`. */
function diff(tree: Tree, spec: Spec, next: { n: number }, where: Map<number, string>): Op[] {
  const ops: Op[] = [];
  const work: [number, Spec][] = [];
  const root = tree.root === 0 ? undefined : tree.get(tree.root);
  if (root === undefined) {
    create(ops, spec, { root: true }, next, where);
  } else if (same(root, spec)) {
    work.push([tree.root, spec]);
  } else {
    ops.push({ op: "remove", id: tree.root });
    create(ops, spec, { root: true }, next, where);
  }
  while (work.length > 0) {
    const [id, s] = work.pop()!;
    const node = tree.get(id);
    if (node === undefined) continue;
    where.set(id, s.where);
    diffProps(ops, id, node.props, s.props);
    if (node.text !== undefined && s.text !== undefined) {
      if (node.text !== s.text) ops.push({ op: "text", id, text: s.text });
    } else if (node.children !== undefined && s.children !== undefined) {
      const matched = diffChildren(ops, tree, id, node.children, s.children, next, where);
      for (let i = matched.length - 1; i >= 0; i--) {
        const m = matched[i];
        if (m !== undefined) work.push([m, s.children[i]!]);
      }
    } else {
      throw new ViewError("content_mismatch", "a node's content does not match its element", { where: s.where });
    }
  }
  return ops;
}

function diffProps(ops: Op[], id: number, old: ReadonlyMap<number, Value>, now: ReadonlyMap<number, Value>): void {
  const set = [...now.entries()]
    .filter(([tag, v]) => {
      const o = old.get(tag);
      return o === undefined || !sameValue(o, v);
    })
    .sort((a, b) => a[0] - b[0])
    .map(([tag, value]) => ({ tag, value }));
  const clear = [...old.keys()].filter((tag) => tag !== EDITS && !now.has(tag)).sort((a, b) => a - b);
  if (set.length > 0) ops.push({ op: "set", id, props: set });
  if (clear.length > 0) ops.push({ op: "clear", id, tags: clear });
}

/** Matches the new children to the old, appends the operations that arrange them, and returns each new child's matched old id. */
function diffChildren(
  ops: Op[],
  tree: Tree,
  parent: number,
  old: readonly number[],
  now: readonly Spec[],
  next: { n: number },
  where: Map<number, string>,
): (number | undefined)[] {
  const info = old.map((id) => tree.get(id)!);
  // The usual case: the same children in the same order.
  if (old.length === now.length && info.every((n, i) => same(n, now[i]!))) return [...old];
  const used = old.map(() => false);
  const keyed = new Map<string, number[]>();
  const unkeyed: number[] = [];
  info.forEach((n, i) => {
    const k = markOf(n.kind, n.props);
    if (k === undefined) unkeyed.push(i);
    else keyed.set(k, [...(keyed.get(k) ?? []), i]);
  });
  // Each new child's old index: by mark among siblings, else the k-th unkeyed new child with the k-th unkeyed old child, when the elements match.
  const matched: (number | undefined)[] = [];
  let nthUnkeyed = 0;
  for (const s of now) {
    let m: number | undefined;
    if (s.mark !== undefined) {
      m = keyed.get(s.mark)?.find((i) => !used[i] && info[i]!.kind.element === s.kind.element && info[i]!.kind.fallback === s.kind.fallback);
    } else {
      const i = unkeyed[nthUnkeyed];
      nthUnkeyed += 1;
      if (i !== undefined && !used[i] && info[i]!.kind.element === s.kind.element && info[i]!.kind.fallback === s.kind.fallback) m = i;
    }
    if (m !== undefined) used[m] = true;
    matched.push(m);
  }
  old.forEach((id, i) => {
    if (!used[i]) ops.push({ op: "remove", id });
  });
  // The matched children that keep their place: the longest run in increasing old order.
  const stays = longestIncreasing(matched, old.length);
  const cur = old.filter((_, i) => used[i]);
  let prev: number | undefined;
  const out: (number | undefined)[] = [];
  now.forEach((s, i) => {
    const after = prev === undefined ? 0 : prev + 1;
    const o = matched[i];
    if (o !== undefined && stays[o]) {
      const id = old[o]!;
      const p = cur.indexOf(id, after);
      prev = p < 0 ? after : p;
      out.push(id);
    } else if (o !== undefined) {
      const id = old[o]!;
      const from = Math.max(cur.indexOf(id), 0);
      cur.splice(from, 1);
      let at = after;
      if (prev !== undefined && from <= prev) at = prev;
      cur.splice(at, 0, id);
      ops.push({ op: "insert", parent, index: at, child: id });
      prev = at;
      out.push(id);
    } else {
      const id = create(ops, s, { root: false, parent, index: after }, next, where);
      cur.splice(after, 0, id);
      prev = after;
      out.push(undefined);
    }
  });
  return out;
}

/** For each old index, whether it is in the longest strictly increasing run of the matched old indices, taken in new order (the children that need not move). */
function longestIncreasing(matched: readonly (number | undefined)[], len: number): boolean[] {
  const seq = matched.filter((m): m is number => m !== undefined);
  const stays = new Array<boolean>(len).fill(false);
  const tails: number[] = [];
  const prev = new Array<number>(seq.length).fill(-1);
  seq.forEach((v, i) => {
    let lo = 0;
    let hi = tails.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (seq[tails[mid]!]! < v) lo = mid + 1;
      else hi = mid;
    }
    if (lo > 0) prev[i] = tails[lo - 1]!;
    if (lo === tails.length) tails.push(i);
    else tails[lo] = i;
  });
  let at = tails.length > 0 ? tails[tails.length - 1]! : -1;
  while (at >= 0) {
    stays[seq[at]!] = true;
    at = prev[at]!;
  }
  return stays;
}
