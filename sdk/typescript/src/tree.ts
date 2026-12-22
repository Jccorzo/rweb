// The retained tree (`docs/VIEW.md`, sections 1, 3 and 7): nodes by id, one root, every node
// reachable from it. It changes only by whole batches, checked as a reader checks them, so a
// batch the tree accepts is one a reader with the same limits accepts; a refused batch leaves
// it exactly as it was. Nothing here recurses on the tree's depth.

import { ViewError, type ViewErrorCode } from "./errors.js";
import { DEFAULT_LIMITS, type Limits } from "./limits.js";
import { opLength, opTag, payloadLength, skippable, type Op, type PropEntry } from "./ops.js";
import { decodeValue, fitsProperty, valueLength, type Value } from "./values.js";
import { ELEMENTS, PROPERTIES, type ElementName, type PropName } from "./vocab.js";
import { ulebLength, utf8Length } from "./wire.js";

const ELEMENT_BY_TAG = new Map<number, ElementName>(
  (Object.keys(ELEMENTS) as ElementName[]).map((name) => [ELEMENTS[name].tag, name]),
);
const PROP_BY_TAG = new Map<number, PropName>(
  (Object.keys(PROPERTIES) as PropName[]).map((name) => [PROPERTIES[name].tag, name]),
);

/** The element of tag `tag`, if this vocabulary has it. */
export function elementOfTag(tag: number): ElementName | undefined {
  return ELEMENT_BY_TAG.get(tag);
}

/** The property of tag `tag`, if this vocabulary has it. */
export function propOfTag(tag: number): PropName | undefined {
  return PROP_BY_TAG.get(tag);
}

/** What a node is: its element tag, and the fallback its producer declared for a reader that does not know the element (0 for none; a known element has none). */
export interface NodeKind {
  readonly element: number;
  readonly fallback: number;
}

/** The element a node of `kind` is drawn as: its own when known, else its fallback when known; `undefined` means its children are drawn. */
export function drawnElement(kind: NodeKind): ElementName | undefined {
  return elementOfTag(kind.element) ?? elementOfTag(kind.fallback);
}

/** Whether nodes of `kind` hold text (else children). */
export function holdsText(kind: NodeKind): boolean {
  const e = drawnElement(kind);
  return e !== undefined && ELEMENTS[e].content === "text";
}

/** A node of a tree. */
export interface TreeNode {
  readonly kind: NodeKind;
  /** Its properties, by tag. */
  readonly props: ReadonlyMap<number, Value>;
  /** Its children, for a node that holds children. */
  readonly children: readonly number[] | undefined;
  /** Its text, for a node that holds text. */
  readonly text: string | undefined;
  /** Its parent's id; 0 for none. */
  readonly parent: number;
}

interface MutNode {
  kind: NodeKind;
  props: Map<number, Value>;
  children: number[] | undefined;
  text: string | undefined;
  parent: number;
}

function copy(n: MutNode): MutNode {
  return {
    kind: n.kind,
    props: new Map(n.props),
    children: n.children === undefined ? undefined : [...n.children],
    text: n.text,
    parent: n.parent,
  };
}

function stringBytes(n: MutNode): number {
  let b = n.text === undefined ? 0 : utf8Length(n.text);
  for (const v of n.props.values()) if (v.type === "string") b += utf8Length(v.value);
  return b;
}

/** A node's properties in tag order. */
export function propsInOrder(props: ReadonlyMap<number, Value>): [number, Value][] {
  return [...props.entries()].sort((a, b) => a[0] - b[0]);
}

class Refusal {
  constructor(
    readonly code: ViewErrorCode,
    readonly text: string,
    readonly node?: number,
    /** Where in its record the refusal is, in bytes from the record's start (`docs/VIEW.md`, section 5); 0 for the record itself. */
    readonly at = 0,
  ) {}
}

/** Bytes before an operation's payload: its tag and its length. */
function headerLength(op: Op): number {
  return ulebLength(opTag(op)) + ulebLength(payloadLength(op));
}

/** A retained view tree. */
export class Tree {
  private nodes = new Map<number, MutNode>();
  private rootId = 0;
  private bytes = 0;

  /** The root's id; 0 for an empty tree. */
  get root(): number {
    return this.rootId;
  }

  /** How many nodes it holds. */
  get size(): number {
    return this.nodes.size;
  }

  /** Bytes of text and string values it holds. */
  get stringBytes(): number {
    return this.bytes;
  }

  /** Node `id`. */
  get(id: number): TreeNode | undefined {
    return this.nodes.get(id);
  }

  /** A copy. */
  clone(): Tree {
    const t = new Tree();
    for (const [id, n] of this.nodes) t.nodes.set(id, copy(n));
    t.rootId = this.rootId;
    t.bytes = this.bytes;
    return t;
  }

  /** Every node with its id and depth (the root is 1), in document order: parents before children, children in order. */
  *walk(): Generator<[number, TreeNode, number]> {
    const stack: [number, number][] = this.rootId === 0 ? [] : [[this.rootId, 1]];
    while (stack.length > 0) {
      const [id, depth] = stack.pop()!;
      const node = this.nodes.get(id);
      if (node === undefined) continue;
      const kids = node.children ?? [];
      for (let i = kids.length - 1; i >= 0; i--) stack.push([kids[i]!, depth + 1]);
      yield [id, node, depth];
    }
  }

  /** Replaces the tree with the one `ops` build from empty, checked as a reader checks a snapshot; on a refusal the tree is unchanged and the error says why. */
  applySnapshot(ops: readonly Op[], limits: Limits = DEFAULT_LIMITS): void {
    const fresh = new Tree();
    fresh.apply(true, ops, limits);
    this.nodes = fresh.nodes;
    this.rootId = fresh.rootId;
    this.bytes = fresh.bytes;
  }

  /** Applies the patch `ops`, checked as a reader checks it; on a refusal the tree is unchanged and the error says why. */
  applyPatch(ops: readonly Op[], limits: Limits = DEFAULT_LIMITS): void {
    this.apply(false, ops, limits);
  }

  private apply(fresh: boolean, ops: readonly Op[], limits: Limits): void {
    const lengths = ops.map(opLength);
    const total = lengths.reduce((a, b) => a + b, 0);
    if (total > limits.maxBatchBytes) {
      throw new ViewError("batch_too_large", `the batch is ${total} bytes, over the limit of ${limits.maxBatchBytes}`, { offset: 0 });
    }
    if (ops.length > limits.maxOps) {
      const offset = lengths.slice(0, limits.maxOps).reduce((a, b) => a + b, 0);
      throw new ViewError("too_many_ops", `the batch has more than ${limits.maxOps} records`, { offset });
    }
    const batch = new Batch(this, fresh, limits);
    let offset = 0;
    for (let i = 0; i < ops.length; i++) {
      const r = batch.op(ops[i]!);
      if (r !== undefined) {
        batch.rollback();
        const at = offset + r.at;
        throw new ViewError(r.code, r.text, r.node === undefined ? { offset: at } : { offset: at, node: r.node });
      }
      offset += lengths[i]!;
    }
    const r = batch.finish();
    if (r !== undefined) {
      batch.rollback();
      throw new ViewError(r.code, r.text, r.node === undefined ? { offset: total } : { offset: total, node: r.node });
    }
  }

  /** The operations of this tree's snapshot, its one encoding (`docs/VIEW.md`, section 7): for each node in document order, `create`, `set` with its properties (if any), `text` (if not empty), then `root` or `insert` at its index under its parent. */
  snapshotOps(): Op[] {
    const ops: Op[] = [];
    if (this.rootId === 0) return ops;
    const stack: [number, number, number][] = [[this.rootId, 0, 0]];
    while (stack.length > 0) {
      const [id, parent, index] = stack.pop()!;
      const node = this.nodes.get(id);
      if (node === undefined) continue;
      pushNodeOps(ops, id, node.kind, node.props, node.text);
      ops.push(parent === 0 ? { op: "root", id } : { op: "insert", parent, index, child: id });
      const kids = node.children ?? [];
      for (let i = kids.length - 1; i >= 0; i--) stack.push([kids[i]!, id, i]);
    }
    return ops;
  }

  // ---- for the batch below ----

  /** @internal */
  _nodes(): Map<number, MutNode> {
    return this.nodes;
  }

  /** @internal */
  _setRoot(id: number): void {
    this.rootId = id;
  }

  /** @internal */
  _addBytes(n: number): void {
    this.bytes += n;
  }
}

/** Appends the operations that make node `id` (not where it goes), as a snapshot writes them. */
export function pushNodeOps(ops: Op[], id: number, kind: NodeKind, props: ReadonlyMap<number, Value>, text: string | undefined): void {
  ops.push({ op: "create", id, element: kind.element, fallback: kind.fallback });
  if (props.size > 0) {
    ops.push({ op: "set", id, props: propsInOrder(props).map(([tag, value]) => ({ tag, value })) });
  }
  if (text !== undefined && text.length > 0) ops.push({ op: "text", id, text });
}

/** One batch being applied: what it changed, so a refusal can put everything back. */
class Batch {
  private readonly backup: Map<number, MutNode | undefined> | undefined;
  private readonly rootBefore: number;
  private readonly bytesBefore: number;
  /** Ids removed in this batch: they may not be created again. */
  private readonly gone = new Set<number>();
  /** Live nodes without a parent that are not the root. */
  private readonly detached = new Set<number>();
  /** Nodes inserted or made root: their subtrees get the depth check at the end. */
  private readonly placed: number[] = [];
  private readonly nodes: Map<number, MutNode>;

  constructor(
    private readonly tree: Tree,
    fresh: boolean,
    private readonly limits: Limits,
  ) {
    this.backup = fresh ? undefined : new Map();
    this.rootBefore = tree.root;
    this.bytesBefore = tree.stringBytes;
    this.nodes = tree._nodes();
  }

  private touch(id: number): void {
    if (this.backup !== undefined && !this.backup.has(id)) {
      const n = this.nodes.get(id);
      this.backup.set(id, n === undefined ? undefined : copy(n));
    }
  }

  private node(id: number): MutNode | Refusal {
    return this.nodes.get(id) ?? new Refusal("no_such_node", `there is no node ${id}`, id);
  }

  rollback(): void {
    for (const [id, old] of this.backup ?? []) {
      if (old === undefined) this.nodes.delete(id);
      else this.nodes.set(id, old);
    }
    this.tree._setRoot(this.rootBefore);
    this.tree._addBytes(this.bytesBefore - this.tree.stringBytes);
  }

  op(op: Op): Refusal | undefined {
    switch (op.op) {
      case "create": {
        if (op.element === 0) return new Refusal("zero_element", "an element tag is never 0", op.id);
        if (this.nodes.has(op.id)) return new Refusal("id_in_use", `node ${op.id} exists`, op.id);
        if (this.gone.has(op.id)) return new Refusal("id_reused", `node ${op.id} was removed in this batch`, op.id);
        this.touch(op.id);
        const kind: NodeKind = elementOfTag(op.element) !== undefined ? { element: op.element, fallback: 0 } : { element: op.element, fallback: op.fallback };
        const text = holdsText(kind);
        this.nodes.set(op.id, { kind, props: new Map(), children: text ? undefined : [], text: text ? "" : undefined, parent: 0 });
        this.detached.add(op.id);
        return undefined;
      }
      case "set":
        return this.set(op.id, op.props, headerLength(op) + ulebLength(op.id));
      case "clear": {
        let at = headerLength(op) + ulebLength(op.id);
        let last = -1;
        for (const tag of op.tags) {
          if (tag <= last) return new Refusal("properties_out_of_order", `property tag ${tag} is not after ${last}`, op.id, at);
          last = tag;
          if (propOfTag(tag) === undefined && !skippable(tag)) return new Refusal("unknown_property", `property tag ${tag} may not be skipped`, op.id, at);
          at += ulebLength(tag);
        }
        const n = this.node(op.id);
        if (n instanceof Refusal) return n;
        this.touch(op.id);
        const node = this.nodes.get(op.id)!;
        const before = stringBytes(node);
        for (const tag of op.tags) node.props.delete(tag);
        this.tree._addBytes(stringBytes(node) - before);
        return undefined;
      }
      case "text": {
        if (!op.text.isWellFormed()) return new Refusal("invalid_utf8", "the text holds a lone surrogate", op.id, headerLength(op) + ulebLength(op.id));
        const len = utf8Length(op.text);
        if (len > this.limits.maxTextBytes) {
          return new Refusal("text_too_long", `the text is ${len} bytes, over the limit of ${this.limits.maxTextBytes}`, op.id, headerLength(op) + ulebLength(op.id));
        }
        const n = this.node(op.id);
        if (n instanceof Refusal) return n;
        if (n.text === undefined) return new Refusal("not_text", `node ${op.id} holds no text`, op.id);
        this.touch(op.id);
        const node = this.nodes.get(op.id)!;
        this.tree._addBytes(len - utf8Length(node.text!));
        node.text = op.text;
        return undefined;
      }
      case "insert":
        return this.insert(op.parent, op.index, op.child);
      case "remove":
        return this.remove(op.id);
      case "root": {
        const n = this.node(op.id);
        if (n instanceof Refusal) return n;
        if (n.parent !== 0) return new Refusal("has_parent", `node ${op.id} has a parent`, op.id);
        if (this.tree.root !== op.id) {
          if (this.tree.root !== 0) this.detached.add(this.tree.root);
          this.tree._setRoot(op.id);
          this.detached.delete(op.id);
          this.placed.push(op.id);
        }
        return undefined;
      }
      case "unknown":
        return skippable(op.tag) ? undefined : new Refusal("unknown_record", `record tag ${op.tag} may not be skipped`);
    }
  }

  private set(id: number, props: readonly PropEntry[], first: number): Refusal | undefined {
    // Every property is read before the node is looked up, as a reader reads the record.
    const changes: [number, Value | undefined][] = [];
    let at = first;
    let last = -1;
    for (const p of props) {
      const len = "raw" in p ? p.raw.length : valueLength(p.value);
      const valueAt = at + ulebLength(p.tag) + ulebLength(len);
      if (p.tag <= last) return new Refusal("properties_out_of_order", `property tag ${p.tag} is not after ${last}`, id, at);
      last = p.tag;
      const prop = propOfTag(p.tag);
      if (prop === undefined) {
        if (!skippable(p.tag)) return new Refusal("unknown_property", `property tag ${p.tag} may not be skipped`, id, at);
      } else if ("value" in p) {
        if (!fitsProperty(prop, p.value)) return new Refusal("bad_value", `property \`${prop}\` does not take that value`, id, valueAt);
        if (p.value.type === "string" && !p.value.value.isWellFormed()) return new Refusal("invalid_utf8", `property \`${prop}\` holds a lone surrogate`, id, valueAt);
        if (p.value.type === "string" && len > this.limits.maxValueBytes) {
          return new Refusal("value_too_long", `property \`${prop}\` is ${len} bytes, over the limit of ${this.limits.maxValueBytes}`, id, valueAt);
        }
        changes.push([p.tag, p.value]);
      } else {
        const d = decodeValue(prop, p.raw, this.limits.maxValueBytes);
        if ("code" in d) return new Refusal(d.code, `property \`${prop}\`: ${d.text}`, id, valueAt + d.at);
        // A value this reader cannot represent (a later vocabulary's) clears the property.
        changes.push([p.tag, d.value]);
      }
      at = valueAt + len;
    }
    const n = this.node(id);
    if (n instanceof Refusal) return n;
    this.touch(id);
    const node = this.nodes.get(id)!;
    const before = stringBytes(node);
    for (const [tag, v] of changes) {
      if (v === undefined) node.props.delete(tag);
      else node.props.set(tag, v);
    }
    this.tree._addBytes(stringBytes(node) - before);
    return undefined;
  }

  private insert(parent: number, index: number, child: number): Refusal | undefined {
    const p = this.node(parent);
    if (p instanceof Refusal) return p;
    if (p.children === undefined) return new Refusal("not_container", `node ${parent} holds text, not children`, parent);
    const c = this.node(child);
    if (c instanceof Refusal) return c;
    if (this.tree.root === child) return new Refusal("root_as_child", `node ${child} is the root`, child);
    // The child may not be the parent or one of its ancestors; the walk is bounded.
    let cur = parent;
    let ancestors = 0;
    for (;;) {
      if (cur === child) return new Refusal("cycle", `node ${child} is node ${parent} or one of its ancestors`, child);
      const up = this.nodes.get(cur)!.parent;
      if (up === 0) break;
      ancestors += 1;
      if (ancestors >= this.limits.maxDepth) return new Refusal("too_deep", `node ${parent} is deeper than ${this.limits.maxDepth} levels`, parent);
      cur = up;
    }
    if (c.parent !== 0) {
      this.touch(c.parent);
      const old = this.nodes.get(c.parent)!;
      old.children = old.children!.filter((x) => x !== child);
    } else {
      this.detached.delete(child);
    }
    this.touch(parent);
    const node = this.nodes.get(parent)!;
    const kids = node.children!;
    if (index > kids.length) return new Refusal("index_out_of_range", `index ${index} is past the ${kids.length} children of node ${parent}`, parent);
    kids.splice(index, 0, child);
    this.touch(child);
    this.nodes.get(child)!.parent = parent;
    this.placed.push(child);
    return undefined;
  }

  private remove(id: number): Refusal | undefined {
    const n = this.node(id);
    if (n instanceof Refusal) return n;
    if (this.tree.root === id) this.tree._setRoot(0);
    else if (n.parent !== 0) {
      this.touch(n.parent);
      const p = this.nodes.get(n.parent)!;
      p.children = p.children!.filter((x) => x !== id);
    } else this.detached.delete(id);
    const stack = [id];
    while (stack.length > 0) {
      const x = stack.pop()!;
      const node = this.nodes.get(x);
      if (node === undefined) continue;
      this.touch(x);
      this.nodes.delete(x);
      stack.push(...(node.children ?? []));
      this.tree._addBytes(-stringBytes(node));
      this.gone.add(x);
    }
    return undefined;
  }

  finish(): Refusal | undefined {
    if (this.detached.size > 0) {
      let id = Infinity;
      for (const d of this.detached) id = Math.min(id, d);
      return new Refusal("unattached", `node ${id} is not reachable from the root`, id);
    }
    if (this.nodes.size > this.limits.maxNodes) {
      return new Refusal("too_many_nodes", `the tree has ${this.nodes.size} nodes, over the limit of ${this.limits.maxNodes}`);
    }
    if (this.tree.stringBytes > this.limits.maxTreeBytes) {
      return new Refusal("tree_too_large", `the tree holds ${this.tree.stringBytes} bytes of text and strings, over the limit of ${this.limits.maxTreeBytes}`);
    }
    if (this.placed.length === 0) return undefined;
    // Depth: every node the batch placed, and everything under it, each looked at once.
    const depthOf = (id: number) => {
      let d = 1;
      let cur = this.nodes.get(id)?.parent ?? 0;
      while (cur !== 0 && d <= this.limits.maxDepth) {
        d += 1;
        cur = this.nodes.get(cur)?.parent ?? 0;
      }
      return d;
    };
    const seen = new Set<number>();
    for (const p of this.placed) {
      if (seen.has(p) || !this.nodes.has(p)) continue;
      const stack: [number, number][] = [[p, depthOf(p)]];
      while (stack.length > 0) {
        const [x, d] = stack.pop()!;
        if (d > this.limits.maxDepth) return new Refusal("too_deep", `node ${x} is deeper than ${this.limits.maxDepth} levels`, x);
        seen.add(x);
        for (const c of this.nodes.get(x)?.children ?? []) if (!seen.has(c)) stack.push([c, d + 1]);
      }
    }
    return undefined;
  }
}
