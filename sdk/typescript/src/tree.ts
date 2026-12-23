// The retained tree (`docs/VIEW.md`, sections 1, 3 and 7): nodes by id, one root, every node
// reachable from it. It changes only by whole batches, checked as a reader checks them, so a
// batch the tree accepts is one a reader with the same limits accepts; a refused batch leaves
// it exactly as it was. Nothing here recurses on the tree's depth.

import { ViewError, type ViewErrorCode } from "./errors.js";
import { DEFAULT_LIMITS, type Limits } from "./limits.js";
import { opLength, opTag, payloadLength, skippable, type Op, type PropEntry } from "./ops.js";
import { decodeValue, fitsProperty, valueLength, type Value } from "./values.js";
import { ELEMENTS, MAX_QUIET_TIME, PROPERTIES, STATES, STATE_STYLES, type ElementName, type PropName } from "./vocab.js";
import { shortcutProblem } from "./shortcut.js";
import { urlProblem } from "./url.js";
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

/** What a node is: its element tag, and the element a reader that does not know it draws instead (0 for none): the vocabulary's for a known element, what its producer declared for one this vocabulary does not have. */
export interface NodeKind {
  readonly element: number;
  readonly fallback: number;
}

/** The kind of a node created with these tags: a known element's fallback is the vocabulary's, whatever the create says. */
export function kindOf(element: number, fallback: number): NodeKind {
  const known = elementOfTag(element);
  if (known === undefined) return { element, fallback };
  const e: { readonly tag: number; readonly fallback?: ElementName } = ELEMENTS[known];
  return { element, fallback: e.fallback === undefined ? 0 : ELEMENTS[e.fallback].tag };
}

const TEXT_INPUTS: readonly number[] = [ELEMENTS.text_input.tag, ELEMENTS.text_area.tag];
const LISTS: readonly number[] = [ELEMENTS.radio_group.tag, ELEMENTS.select.tag];
/** The elements whose children are a label: no button or control may be in one. */
const LABELS: readonly number[] = [ELEMENTS.button.tag, ELEMENTS.checkbox.tag, ELEMENTS.switch.tag, ELEMENTS.disclosure.tag];
/** The elements that hold runs of text, and nothing else. */
const TEXTS: readonly (ElementName | undefined)[] = ["paragraph", "heading"];
/** The elements that are runs of text and can be nothing else (a `text` is a run where runs go, and a text of its own anywhere else). */
const RUNS: readonly (ElementName | undefined)[] = ["strong", "emphasis", "code", "link", "struck"];
/** The elements that show an image. */
const IMAGES: readonly (ElementName | undefined)[] = ["image", "picture"];
/** What an article may hold: what is read, and links in its text (a box is its children). */
const READ: readonly (ElementName | undefined)[] = [
  undefined, "box", "text", ...TEXTS, ...RUNS, ...IMAGES, "item_list", "item", "quote", "code_block", "table", "table_row", "table_cell", "rule", "figure",
];
/** The blocks of a text whose depth inside one another is bounded. */
const NESTS: readonly (ElementName | undefined)[] = ["item_list", "quote", "table", "figure"];
/** The one element whose child each of these must be. */
const GOES_IN: { readonly [E in ElementName]?: ElementName } = { item: "item_list", table_row: "table", table_cell: "table_row" };
/** The one element each of these holds. */
const HOLDS_ONLY: { readonly [E in ElementName]?: ElementName } = { item_list: "item", table: "table_row", table_row: "table_cell" };
/** The elements that lead somewhere. */
const LINKS: readonly (ElementName | undefined)[] = ["link", "link_box"];
/** The elements the user acts on, besides a clickable box: none may be in a link, whose whole box leads elsewhere. */
const ACTED_ON: readonly (ElementName | undefined)[] = [
  ...LINKS, "form", "button", "text_input", "text_area", "checkbox", "switch", "radio_group", "select", "disclosure",
];
/** The properties a node drawn as each of these must have. */
const REQUIRED: { readonly [E in ElementName]?: readonly PropName[] } = {
  heading: ["heading_level"],
  link: ["href"],
  link_box: ["href"],
  image: ["src", "image_width", "image_height"],
  disclosure: ["toggles"],
  list: ["total_rows", "row_height"],
  row: ["row_index"],
};
const CLICKABLE = PROPERTIES.clickable.tag;
const SHORTCUT = PROPERTIES.shortcut.tag;

/** The least and the most a count property may be, for those with a range. */
function rangeOf(prop: PropName, limits: Limits): readonly [number, number] | undefined {
  switch (prop) {
    case "heading_level":
      return [1, 6];
    case "image_width":
    case "image_height":
      return [1, limits.maxImageSide];
    case "hover_opacity":
    case "pressed_opacity":
    case "focus_opacity":
    case "disabled_opacity":
      return [0, 100];
    case "quiet_time":
      return [0, MAX_QUIET_TIME];
    case "total_rows":
      return [0, limits.maxTotalRows];
    case "row_height":
      return [1, limits.maxRowHeight];
    default:
      return undefined;
  }
}

/** The tags of the properties that set a style in a state. */
const STATE_PROPS = new Set<number>(STATES.flatMap((s) => STATE_STYLES.map((style) => PROPERTIES[`${s}_${style}`].tag)));

/** Whether the property of tag `tag` sets a style in a state. */
export function isStateStyle(tag: number): boolean {
  return STATE_PROPS.has(tag);
}

/** What a tree declares for the browser to carry out (`docs/VIEW.md`, section 17), counted for its bounds. */
interface Declared {
  readonly stateStyles: number;
  readonly disclosures: number;
  /** Dialogs, popovers and menus. */
  readonly overlays: number;
  readonly shortcuts: number;
}

const NOTHING_DECLARED: Declared = { stateStyles: 0, disclosures: 0, overlays: 0, shortcuts: 0 };

/** What `n` declares. */
function declaredBy(n: MutNode): Declared {
  let stateStyles = 0;
  for (const tag of n.props.keys()) if (STATE_PROPS.has(tag)) stateStyles += 1;
  return {
    stateStyles,
    disclosures: n.kind.element === DISCLOSURE ? 1 : 0,
    overlays: OVERLAYS.includes(n.kind.element) ? 1 : 0,
    shortcuts: n.props.has(SHORTCUT) ? 1 : 0,
  };
}

/** The elements without a box of their own, which nothing can show or hide. */
const NO_BOX: readonly (ElementName | undefined)[] = ["text", ...RUNS, "option"];
const KEY = PROPERTIES.key.tag;
const TOGGLES = PROPERTIES.toggles.tag;
const ANCHOR = PROPERTIES.anchor.tag;
const CHECKED = PROPERTIES.checked.tag;

/** Whether the property of tag `tag` names a node, or says which one a name is of. */
function namesNode(tag: number): boolean {
  return tag === KEY || tag === TOGGLES || tag === ANCHOR;
}

/** The elements a form's submit carries when they are named. */
const CONTROLS: readonly number[] = [...TEXT_INPUTS, ELEMENTS.checkbox.tag, ELEMENTS.switch.tag, ...LISTS];
const CHECKS: readonly number[] = [ELEMENTS.checkbox.tag, ELEMENTS.switch.tag];
const DISCLOSURE = ELEMENTS.disclosure.tag;
const DIALOG = ELEMENTS.dialog.tag;
const POPOVER = ELEMENTS.popover.tag;
const MENU = ELEMENTS.menu.tag;
/** What is shown over the page while the disclosure that toggles it is on. */
const OVERLAYS: readonly number[] = [DIALOG, POPOVER, MENU];
/** What no menu holds: a control the arrow keys move in, a list, and what is shown over the page itself. */
const NO_ITEMS: readonly number[] = [...TEXT_INPUTS, ...LISTS, ELEMENTS.list.tag, ...OVERLAYS];
const NAME = PROPERTIES.name.tag;
const HEADER_ROW = PROPERTIES.header_row.tag;
/** The properties that say something about a list's rows. */
const OF_LISTS: readonly number[] = [PROPERTIES.total_rows.tag, PROPERTIES.row_height.tag, PROPERTIES.row_index.tag];

/** The count property `name` of a node, 0 when it has none. */
function countOf(node: TreeNode, name: PropName): number {
  const v = node.props.get(PROPERTIES[name].tag);
  return v?.type === "count" ? v.value : 0;
}

/** What the user changes in a node of element tag `element`: its text, whether it is on (for a disclosure: open), or which of its options is chosen; `undefined` for one that is no control. */
export function controlOf(element: number): "text" | "check" | "choice" | undefined {
  return TEXT_INPUTS.includes(element) ? "text" : CHECKS.includes(element) || element === DISCLOSURE ? "check" : LISTS.includes(element) ? "choice" : undefined;
}

/** The element a node of `kind` is drawn as: its own when known, else its fallback when known; `undefined` means its children are drawn. */
export function drawnElement(kind: NodeKind): ElementName | undefined {
  return elementOfTag(kind.element) ?? elementOfTag(kind.fallback);
}

/** Whether nodes of `kind` are clicked when they are `clickable`: a box or a button. Text and an image are not, and a link is followed by the browser, which tells its page nothing. */
export function takesClicks(kind: NodeKind): boolean {
  const e = drawnElement(kind);
  return e === "box" || e === "button";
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
  for (const v of n.props.values()) if (v.type === "string" || v.type === "url") b += utf8Length(v.value);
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
  private images = 0;
  private declared = NOTHING_DECLARED;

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
    t.images = this.images;
    t.declared = this.declared;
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
    this.images = fresh.images;
    this.declared = fresh.declared;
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

  /** @internal How many of its nodes draw an image, after `n` more. */
  _addImages(n: number): number {
    this.images += n;
    return this.images;
  }

  /** @internal What it declares for the browser to carry out. */
  _declared(): Declared {
    return this.declared;
  }

  /** @internal */
  _setDeclared(d: Declared): void {
    this.declared = d;
  }

  /** @internal Counts what a node declares now in place of what it declared before. */
  _declares(before: Declared, now: Declared): void {
    this.declared = {
      stateStyles: this.declared.stateStyles - before.stateStyles + now.stateStyles,
      disclosures: this.declared.disclosures - before.disclosures + now.disclosures,
      overlays: this.declared.overlays - before.overlays + now.overlays,
      shortcuts: this.declared.shortcuts - before.shortcuts + now.shortcuts,
    };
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
  private readonly imagesBefore: number;
  private readonly declaredBefore: Declared;
  /** Ids removed in this batch: they may not be created again. */
  private readonly gone = new Set<number>();
  /** Live nodes without a parent that are not the root. */
  private readonly detached = new Set<number>();
  /** Nodes inserted or made root: their subtrees get the depth check at the end. */
  private readonly placed: number[] = [];
  /** Nodes whose `name` the batch set: their forms get the check on names at the end. */
  private readonly named: number[] = [];
  /** Nodes that lost a property, or whose `clickable` the batch set: they get the check on text and links at the end. */
  private readonly changed: number[] = [];
  /** Whether the batch set or cleared a `key`, a `toggles` or an `anchor`: what disclosures and overlays name gets the check at the end. */
  private keyed = false;
  /** Whether the batch set a `checked`: how many overlays are open is counted again. */
  private checked = false;
  /** Nodes that lost a child, and lists and rows whose numbers the batch changed: their lists get the check on rows at the end. */
  private readonly listed: number[] = [];
  /** Nodes whose `header_row` the batch set: their tables get the check on blocks at the end. */
  private readonly headed: number[] = [];
  private readonly nodes: Map<number, MutNode>;

  constructor(
    private readonly tree: Tree,
    fresh: boolean,
    private readonly limits: Limits,
  ) {
    this.backup = fresh ? undefined : new Map();
    this.rootBefore = tree.root;
    this.bytesBefore = tree.stringBytes;
    this.imagesBefore = tree._addImages(0);
    this.declaredBefore = tree._declared();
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
    this.tree._addImages(this.imagesBefore - this.tree._addImages(0));
    this.tree._setDeclared(this.declaredBefore);
  }

  op(op: Op): Refusal | undefined {
    switch (op.op) {
      case "create": {
        if (op.element === 0) return new Refusal("zero_element", "an element tag is never 0", op.id);
        if (this.nodes.has(op.id)) return new Refusal("id_in_use", `node ${op.id} exists`, op.id);
        if (this.gone.has(op.id)) return new Refusal("id_reused", `node ${op.id} was removed in this batch`, op.id);
        this.touch(op.id);
        const kind = kindOf(op.element, op.fallback);
        const text = holdsText(kind);
        if (IMAGES.includes(drawnElement(kind))) this.tree._addImages(1);
        const node: MutNode = { kind, props: new Map(), children: text ? undefined : [], text: text ? "" : undefined, parent: 0 };
        this.tree._declares(NOTHING_DECLARED, declaredBy(node));
        this.nodes.set(op.id, node);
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
        this.changed.push(op.id);
        if (op.tags.some(namesNode)) this.keyed = true;
        if (op.tags.some((tag) => OF_LISTS.includes(tag))) this.listed.push(op.id);
        this.touch(op.id);
        const node = this.nodes.get(op.id)!;
        const before = stringBytes(node);
        const declared = declaredBy(node);
        for (const tag of op.tags) node.props.delete(tag);
        this.tree._addBytes(stringBytes(node) - before);
        this.tree._declares(declared, declaredBy(node));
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
        if (TEXT_INPUTS.includes(n.kind.element) && len > this.limits.maxInputBytes) {
          return new Refusal("input_too_long", `the text input's text is ${len} bytes, over the limit of ${this.limits.maxInputBytes}`, op.id);
        }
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
        if (p.value.type === "url") {
          if (len > this.limits.maxUrlBytes) return new Refusal("url_too_long", `property \`${prop}\` is ${len} bytes, over the limit of ${this.limits.maxUrlBytes}`, id, valueAt);
          const why = urlProblem(p.value.value);
          if (why !== undefined) return new Refusal("bad_url", `property \`${prop}\` is not a URL it may be: ${why}`, id, valueAt);
        }
        changes.push([p.tag, p.value]);
      } else {
        const d = decodeValue(prop, p.raw, this.limits);
        if ("code" in d) return new Refusal(d.code, `property \`${prop}\`: ${d.text}`, id, valueAt + d.at);
        // A value this reader cannot represent (a later vocabulary's) clears the property.
        changes.push([p.tag, d.value]);
      }
      at = valueAt + len;
    }
    const n = this.node(id);
    if (n instanceof Refusal) return n;
    for (const [tag, v] of changes) {
      const range = rangeOf(propOfTag(tag)!, this.limits);
      if (range !== undefined && v?.type === "count" && (v.value < range[0] || v.value > range[1])) {
        return new Refusal("out_of_range", `property \`${propOfTag(tag)}\` is ${v.value}, not ${range[0]} to ${range[1]}`, id);
      }
      if (tag === SHORTCUT && v?.type === "string") {
        const why = shortcutProblem(v.value);
        if (why !== undefined) return new Refusal("bad_shortcut", `a page may not bind \`${v.value}\`: ${why}`, id);
      }
    }
    if (changes.some(([tag]) => tag === NAME)) this.named.push(id);
    if (changes.some(([tag]) => namesNode(tag))) this.keyed = true;
    if (changes.some(([tag]) => tag === CHECKED)) this.checked = true;
    if (changes.some(([tag, v]) => tag === CLICKABLE || v === undefined)) this.changed.push(id);
    if (changes.some(([tag]) => OF_LISTS.includes(tag))) this.listed.push(id);
    if (changes.some(([tag]) => tag === HEADER_ROW)) this.headed.push(id);
    this.touch(id);
    const node = this.nodes.get(id)!;
    const before = stringBytes(node);
    const declared = declaredBy(node);
    for (const [tag, v] of changes) {
      if (v === undefined) node.props.delete(tag);
      else node.props.set(tag, v);
    }
    this.tree._addBytes(stringBytes(node) - before);
    this.tree._declares(declared, declaredBy(node));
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
      this.listed.push(c.parent);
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
      this.listed.push(n.parent);
    } else this.detached.delete(id);
    const stack = [id];
    while (stack.length > 0) {
      const x = stack.pop()!;
      const node = this.nodes.get(x);
      if (node === undefined) continue;
      this.touch(x);
      this.nodes.delete(x);
      if (IMAGES.includes(drawnElement(node.kind))) this.tree._addImages(-1);
      stack.push(...(node.children ?? []));
      this.tree._addBytes(-stringBytes(node));
      this.tree._declares(declaredBy(node), NOTHING_DECLARED);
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
    const images = this.tree._addImages(0);
    if (images > this.limits.maxImages) return new Refusal("too_many_images", `the tree has ${images} images, over the limit of ${this.limits.maxImages}`);
    const refused = this.checkDeclared() ?? this.checkForms() ?? this.checkText() ?? this.checkLists() ?? this.checkBlocks();
    if (refused !== undefined) return refused;
    return this.checkDepth() ?? this.checkNamed();
  }

  private checkDepth(): Refusal | undefined {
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

  /** The bounds on what the page declares for the browser to carry out, over the whole tree. */
  private checkDeclared(): Refusal | undefined {
    const { stateStyles, disclosures, shortcuts } = this.tree._declared();
    if (stateStyles > this.limits.maxStateStyles) {
      return new Refusal("too_many_state_styles", `the tree has ${stateStyles} styles of states, over the limit of ${this.limits.maxStateStyles}`);
    }
    if (disclosures > this.limits.maxDisclosures) {
      return new Refusal("too_many_disclosures", `the tree has ${disclosures} disclosures, over the limit of ${this.limits.maxDisclosures}`);
    }
    if (shortcuts > this.limits.maxShortcuts) {
      return new Refusal("too_many_shortcuts", `the tree binds ${shortcuts} keys, over the limit of ${this.limits.maxShortcuts}`);
    }
    return undefined;
  }

  /**
   * What disclosures and overlays name: each disclosure one node it can show and hide (one with a
   * box, not itself nor around it, that no other names), and each dialog, popover and menu what
   * [`checkOverlays`] says. A batch that places, removes, keys and opens nothing cannot change it.
   */
  private checkNamed(): Refusal | undefined {
    const { disclosures: some, overlays: over } = this.tree._declared();
    if (some === 0 && over === 0) return undefined;
    if (this.placed.length === 0 && this.gone.size === 0 && !this.keyed && !(this.checked && over > 0)) return undefined;
    const disclosures: [number, string][] = [];
    const overlays: number[] = [];
    const keyed = new Map<string, number[]>();
    for (const [id, node] of this.tree.walk()) {
      const key = node.props.get(KEY);
      if (key?.type === "string") {
        const same = keyed.get(key.value);
        if (same === undefined) keyed.set(key.value, [id]);
        else same.push(id);
      }
      const toggles = node.props.get(TOGGLES);
      if (node.kind.element === DISCLOSURE) disclosures.push([id, toggles?.type === "string" ? toggles.value : ""]);
      if (OVERLAYS.includes(node.kind.element)) overlays.push(id);
    }
    const openers = new Map<number, number>();
    for (const [id, key] of disclosures) {
      const bad = (why: string) => new Refusal("bad_toggle", `node ${id} toggles no node it can: ${why}`, id);
      const [target, second] = keyed.get(key) ?? [];
      if (target === undefined) return bad("no node has that key");
      if (second !== undefined) return bad("several nodes have that key");
      if (NO_BOX.includes(drawnElement(this.nodes.get(target)!.kind))) return bad("the node has no box of its own");
      for (let up = id; up !== 0; up = this.nodes.get(up)!.parent) if (up === target) return bad("the node is the disclosure itself, or around it");
      if (openers.has(target)) return bad("another disclosure toggles the node");
      openers.set(target, id);
    }
    return this.checkOverlays(overlays, openers, keyed);
  }

  /** The nearest node around `id` whose element is one of `elements`, not counting itself. */
  private around(id: number, elements: readonly number[]): number | undefined {
    for (let up = this.nodes.get(id)!.parent; up !== 0; up = this.nodes.get(up)!.parent) {
      if (elements.includes(this.nodes.get(up)!.kind.element)) return up;
    }
    return undefined;
  }

  /**
   * The dialogs, popovers and menus `overlays`, in tree order, each toggled by the disclosure
   * `openers` has for it (`docs/VIEW.md`, section 18): each is toggled by one; the anchor of a
   * popover or menu is one node with a box, not in it; such a one is in the same dialog as what
   * toggles it; a menu holds only items, and is opened from no menu that is opened from another;
   * and no more are open than may be.
   */
  private checkOverlays(overlays: readonly number[], openers: ReadonlyMap<number, number>, keyed: ReadonlyMap<string, readonly number[]>): Refusal | undefined {
    const element = (id: number) => this.nodes.get(id)!.kind.element;
    /** The menu `id` is in, when nothing else that is shown over the page is nearer. */
    const menuOf = (id: number) => {
      const around = this.around(id, OVERLAYS);
      return around !== undefined && element(around) === MENU ? around : undefined;
    };
    const targets = new Map([...openers].map(([target, id]) => [id, target]));
    let open = 0;
    for (const id of overlays) {
      const bad = (why: string) => new Refusal("bad_overlay", `node ${id} is no dialog, popover or menu it can be: ${why}`, id);
      const opener = openers.get(id);
      if (opener === undefined) return bad("no disclosure toggles it");
      const on = this.nodes.get(opener)!.props.get(CHECKED);
      if (on?.type === "bool" && on.value) open += 1;
      if (element(id) === DIALOG) continue;
      const anchor = this.nodes.get(id)!.props.get(ANCHOR);
      if (anchor?.type === "string") {
        const [at, second] = keyed.get(anchor.value) ?? [];
        if (at === undefined) return bad("no node has the key of its anchor");
        if (second !== undefined) return bad("several nodes have the key of its anchor");
        for (let up = at; up !== 0; up = this.nodes.get(up)!.parent) if (up === id) return bad("its anchor is the node itself, or in it");
        if (NO_BOX.includes(drawnElement(this.nodes.get(at)!.kind))) return bad("its anchor has no box of its own");
      }
      if (this.around(id, [DIALOG]) !== this.around(opener, [DIALOG])) return bad("it and the disclosure that toggles it are not in the same dialog");
      if (element(id) !== MENU) continue;
      const above = menuOf(opener);
      const first = above === undefined ? undefined : openers.get(above);
      if (first !== undefined && menuOf(first) !== undefined) return bad("it is a menu two menus down");
      const stack = [...this.nodes.get(id)!.children!].reverse();
      while (stack.length > 0) {
        const inside = stack.pop()!;
        const target = targets.get(inside);
        const opens = target !== undefined && (element(target) === DIALOG || element(target) === MENU);
        if (NO_ITEMS.includes(element(inside)) || (element(inside) === DISCLOSURE && !opens)) return bad(`it is a menu, and node ${inside} is no item of one`);
        const kids = this.nodes.get(inside)!.children ?? [];
        for (let i = kids.length - 1; i >= 0; i--) stack.push(kids[i]!);
      }
    }
    if (open > this.limits.maxOpenOverlays) {
      return new Refusal("too_many_open", `the page has ${open} dialogs, popovers and menus open, over the limit of ${this.limits.maxOpenOverlays}`);
    }
    return undefined;
  }

  /**
   * The checks on forms and option lists, for every part of the tree the batch placed or
   * renamed: each option is in a select or radio group and each child of one is an option,
   * within the limit; no form is in a form and no button, disclosure or control in a button,
   * disclosure, checkbox or switch; and each form's named controls have different names, within the limit.
   */
  private checkForms(): Refusal | undefined {
    const forms = new Set<number>();
    const lists = new Set<number>();
    const seen = new Set<number>();
    const misplaced = (id: number) => new Refusal("misplaced", `node ${id} is where its element may not be`, id);
    // Placed near the whole tree (a snapshot): the whole tree, from the root, in one walk.
    const whole = this.placed.length * this.limits.maxDepth >= this.nodes.size;
    for (const top of whole ? [this.tree.root] : [...this.placed, ...this.named]) {
      if (seen.has(top) || !this.nodes.has(top)) continue;
      // Up: the form, the list and the label this part is in.
      let labelled = false;
      let parent = this.nodes.get(top)!.parent;
      for (let up = parent; up !== 0; up = this.nodes.get(up)!.parent) {
        const kind = this.nodes.get(up)!.kind.element;
        if (kind === ELEMENTS.form.tag) forms.add(up);
        if (up === parent && LISTS.includes(kind)) lists.add(up);
        if (LABELS.includes(kind)) labelled = true;
      }
      // Down: everything in it, each node with whether it is in a label.
      const stack: [number, boolean][] = [[top, labelled]];
      while (stack.length > 0) {
        const [id, inLabel] = stack.pop()!;
        if (seen.has(id)) continue;
        seen.add(id);
        const n = this.nodes.get(id)!;
        const kind = n.kind.element;
        if (kind === ELEMENTS.form.tag) forms.add(id);
        if (LISTS.includes(kind)) lists.add(id);
        parent = n.parent;
        if (kind === ELEMENTS.option.tag && !(parent !== 0 && LISTS.includes(this.nodes.get(parent)!.kind.element))) return misplaced(id);
        if (inLabel && (kind === ELEMENTS.button.tag || kind === DISCLOSURE || CONTROLS.includes(kind))) return misplaced(id);
        for (const c of n.children ?? []) stack.push([c, inLabel || LABELS.includes(kind)]);
      }
    }
    for (const list of lists) {
      const kids = this.nodes.get(list)!.children!;
      const other = kids.find((c) => this.nodes.get(c)!.kind.element !== ELEMENTS.option.tag);
      if (other !== undefined) return misplaced(other);
      if (kids.length > this.limits.maxOptions) return new Refusal("too_many_options", `node ${list} has more than ${this.limits.maxOptions} options`, list);
    }
    for (const form of forms) {
      const names = new Set<string>();
      const stack = [...this.nodes.get(form)!.children!].reverse();
      while (stack.length > 0) {
        const id = stack.pop()!;
        const n = this.nodes.get(id)!;
        if (n.kind.element === ELEMENTS.form.tag) return misplaced(id);
        const name = CONTROLS.includes(n.kind.element) ? n.props.get(NAME) : undefined;
        if (name?.type === "string") {
          if (names.has(name.value)) return new Refusal("duplicate_name", `node ${id} has the name of another control of form ${form}`, id);
          names.add(name.value);
          if (names.size > this.limits.maxFormControls) return new Refusal("too_many_controls", `form ${form} has more than ${this.limits.maxFormControls} named controls`, form);
        }
        for (let i = (n.children ?? []).length - 1; i >= 0; i--) stack.push(n.children![i]!);
      }
    }
    return undefined;
  }

  /**
   * The checks on text, links and images, for every part of the tree the batch placed and every
   * node that lost a property: runs of text are in a paragraph or heading, which holds only runs,
   * within the limit; a node has the properties its element must have; nothing the user acts on
   * is in a link; no link is in a button, checkbox or switch; and no dialog, popover or menu is in
   * any of them. An element this vocabulary does not have is taken for what is drawn instead.
   */
  private checkText(): Refusal | undefined {
    const max = this.limits.maxRuns;
    const tooMany = (id: number) => new Refusal("too_many_runs", `node ${id} has more than ${max} runs of text`, id);
    const seen = new Set<number>();
    const whole = this.placed.length > 0 && this.placed.length * this.limits.maxDepth >= this.nodes.size;
    for (const top of whole ? [this.tree.root] : [...this.placed, ...this.changed]) {
      if (seen.has(top) || !this.nodes.has(top)) continue;
      // Up: what this part is in.
      const parent = this.nodes.get(top)!.parent;
      const inRuns = parent !== 0 && TEXTS.includes(drawnElement(this.nodes.get(parent)!.kind));
      if (inRuns && this.nodes.get(parent)!.children!.length > max) return tooMany(parent);
      let linked = false;
      let labelled = false;
      for (let up = parent; up !== 0; up = this.nodes.get(up)!.parent) {
        const kind = this.nodes.get(up)!.kind;
        if (drawnElement(kind) === "link_box") linked = true;
        if (LABELS.includes(kind.element)) labelled = true;
      }
      // Down: everything in it, in order.
      const stack: [number, boolean, boolean, boolean][] = [[top, inRuns, linked, labelled]];
      while (stack.length > 0) {
        const [id, run, inLink, inLabel] = stack.pop()!;
        if (seen.has(id)) continue;
        seen.add(id);
        const n = this.nodes.get(id)!;
        const element = drawnElement(n.kind);
        const click = n.props.get(CLICKABLE);
        const actedOn = ACTED_ON.includes(element) || (element === "box" && click?.type === "bool" && click.value);
        const misplaced = run ? element !== "text" && !RUNS.includes(element) : RUNS.includes(element);
        if (misplaced || (inLink && actedOn) || (inLabel && LINKS.includes(element)) || ((inLink || inLabel) && OVERLAYS.includes(n.kind.element))) {
          return new Refusal("misplaced", `node ${id} is where its element may not be`, id);
        }
        for (const prop of (element === undefined ? undefined : REQUIRED[element]) ?? []) {
          if (!n.props.has(PROPERTIES[prop].tag)) return new Refusal("missing_property", `node ${id} has no \`${prop}\`, which it must have`, id);
        }
        const kids = n.children ?? [];
        const holds = TEXTS.includes(element);
        if (holds && kids.length > max) return tooMany(id);
        for (let i = kids.length - 1; i >= 0; i--) stack.push([kids[i]!, holds, inLink || element === "link_box", inLabel || LABELS.includes(n.kind.element)]);
      }
    }
    return undefined;
  }

  /**
   * The checks on long lists, for every part of the tree the batch placed and every list whose
   * rows or numbers it changed: a row or a `list_rest` is in a list, a list is inside at most
   * `maxListDepth` lists (itself counted), and what each list holds is right (`checkList`). An
   * element this vocabulary does not have is taken for what is drawn instead.
   */
  private checkLists(): Refusal | undefined {
    const draws = (id: number): ElementName | undefined => {
      const n = this.nodes.get(id);
      return n === undefined ? undefined : drawnElement(n.kind);
    };
    const lists = new Set<number>();
    const whole = this.placed.length > 0 && this.placed.length * this.limits.maxDepth >= this.nodes.size;
    if (!whole) {
      for (const id of this.listed) {
        const element = draws(id);
        if (element === "list") lists.add(id);
        else if (element === "row") lists.add(this.nodes.get(id)!.parent);
      }
    }
    const seen = new Set<number>();
    for (const top of whole ? [this.tree.root] : this.placed) {
      if (seen.has(top) || !this.nodes.has(top)) continue;
      // Up: how many lists this part is in, and whether it is right in one.
      const parent = this.nodes.get(top)!.parent;
      let around = 0;
      for (let up = parent; up !== 0; up = this.nodes.get(up)!.parent) if (draws(up) === "list") around += 1;
      const inList = draws(parent) === "list";
      if (inList) lists.add(parent);
      // Down: everything in it, in order.
      const stack: [number, boolean, number][] = [[top, inList, around]];
      while (stack.length > 0) {
        const [id, rowsGoHere, outer] = stack.pop()!;
        if (seen.has(id)) continue;
        seen.add(id);
        const element = draws(id);
        if ((element === "row" || element === "list_rest") && !rowsGoHere) {
          return new Refusal("misplaced", `node ${id} is where its element may not be`, id);
        }
        const list = element === "list";
        const depth = outer + (list ? 1 : 0);
        if (list) {
          if (depth > this.limits.maxListDepth) return new Refusal("list_too_deep", `list ${id} is inside more than ${this.limits.maxListDepth} lists, itself counted`, id);
          lists.add(id);
        }
        const kids = this.nodes.get(id)!.children ?? [];
        for (let i = kids.length - 1; i >= 0; i--) stack.push([kids[i]!, list, depth]);
      }
    }
    for (const list of [...lists].sort((a, b) => a - b)) {
      const refused = this.checkList(list);
      if (refused !== undefined) return refused;
    }
    return undefined;
  }

  /**
   * What list `id` holds: rows, each once and in the order of their indices, all below its
   * total, within the limit, then at most one `list_rest`, which a list that does not hold all
   * its rows must have; and its height, within the limit.
   */
  private checkList(id: number): Refusal | undefined {
    const list = this.nodes.get(id);
    if (list === undefined) return undefined;
    const { maxListHeight, maxListRows } = this.limits;
    const total = countOf(list, "total_rows");
    const height = total * countOf(list, "row_height");
    if (height > maxListHeight) return new Refusal("list_too_high", `list ${id} would be ${height} pixels high, over the limit of ${maxListHeight}`, id);
    let next = 0;
    let held = 0;
    let rest = false;
    for (const child of list.children ?? []) {
      const n = this.nodes.get(child)!;
      const element = drawnElement(n.kind);
      if (rest || (element !== "row" && element !== "list_rest")) return new Refusal("misplaced", `node ${child} is where its element may not be`, child);
      if (element === "list_rest") {
        rest = true;
        continue;
      }
      held += 1;
      if (held > maxListRows) return new Refusal("too_many_rows", `list ${id} would hold more than ${maxListRows} rows at once`, id);
      const index = countOf(n, "row_index");
      if (index >= total) return new Refusal("row_outside", `row ${child} is row ${index} of a list that has ${total} rows, counted from 0`, child);
      if (index < next) return new Refusal("row_order", `row ${child} is row ${index} of its list, not after the row before it`, child);
      next = index + 1;
    }
    if (held < total && !rest) return new Refusal("missing_rest", `list ${id} does not hold all its rows and does not say so`, id);
    return undefined;
  }

  /**
   * The checks on the blocks of a text, for every part of the tree the batch placed and every node
   * it changed that they depend on: an item is in an item list, a table's row in a table and its
   * cell in a row, and those hold nothing else; a rule holds nothing; an article holds only what is
   * read (`READ`), and no article; quotes, item lists, tables and figures are inside one another
   * within `maxBlockDepth`; and what each table holds is right (`checkTable`). An element this
   * vocabulary does not have is taken for what is drawn instead.
   */
  private checkBlocks(): Refusal | undefined {
    const draws = (id: number): ElementName | undefined => {
      const n = this.nodes.get(id);
      return n === undefined ? undefined : drawnElement(n.kind);
    };
    const tables = new Set<number>();
    const whole = this.placed.length > 0 && this.placed.length * this.limits.maxDepth >= this.nodes.size;
    // A table one of whose rows says something else of itself, or that got a row.
    for (const id of [...this.headed, ...this.placed]) {
      const parent = this.nodes.get(id)?.parent ?? 0;
      const element = draws(parent);
      if (element === "table" || element === "table_row") tables.add(parent);
    }
    const seen = new Set<number>();
    for (const top of whole ? [this.tree.root] : [...this.placed, ...this.changed]) {
      if (seen.has(top) || !this.nodes.has(top)) continue;
      // Up: what this part is in.
      const parent = this.nodes.get(top)!.parent;
      let around = 0;
      let read = false;
      for (let up = parent; up !== 0; up = this.nodes.get(up)!.parent) {
        const element = draws(up);
        if (NESTS.includes(element)) around += 1;
        if (element === "article") read = true;
      }
      // Down: everything in it, in order.
      const stack: [number, ElementName | undefined, number, boolean][] = [[top, draws(parent), around, read]];
      while (stack.length > 0) {
        const [id, within, outer, inArticle] = stack.pop()!;
        if (seen.has(id)) continue;
        seen.add(id);
        const n = this.nodes.get(id)!;
        const element = drawnElement(n.kind);
        const goesIn = element === undefined ? undefined : GOES_IN[element];
        const only = within === undefined ? undefined : HOLDS_ONLY[within];
        const click = n.props.get(CLICKABLE);
        const acted = !READ.includes(element) || (element === "box" && click?.type === "bool" && click.value);
        if ((goesIn !== undefined && within !== goesIn) || (only !== undefined && element !== only) || within === "rule" || (inArticle && acted)) {
          return new Refusal("misplaced", `node ${id} is where its element may not be`, id);
        }
        const depth = outer + (NESTS.includes(element) ? 1 : 0);
        const { maxBlockDepth } = this.limits;
        if (depth > maxBlockDepth) return new Refusal("blocks_too_deep", `node ${id} is inside more than ${maxBlockDepth} quotes, item lists, tables and figures, itself counted`, id);
        if (element === "table" || element === "table_row") tables.add(id);
        const kids = n.children ?? [];
        for (let i = kids.length - 1; i >= 0; i--) stack.push([kids[i]!, element, depth, inArticle || element === "article"]);
      }
    }
    for (const table of [...tables].sort((a, b) => a - b)) {
      const refused = this.checkTable(table);
      if (refused !== undefined) return refused;
    }
    return undefined;
  }

  /** What table or row `id` holds: a table at most `maxTableRows` rows, of which only the first may be its header; a row at most `maxTableColumns` cells. */
  private checkTable(id: number): Refusal | undefined {
    const node = this.nodes.get(id);
    if (node === undefined) return undefined;
    const { maxTableRows, maxTableColumns } = this.limits;
    const kids = node.children ?? [];
    if (drawnElement(node.kind) === "table_row") {
      return kids.length > maxTableColumns ? new Refusal("too_many_columns", `table row ${id} would hold more than ${maxTableColumns} cells`, id) : undefined;
    }
    if (kids.length > maxTableRows) return new Refusal("too_many_table_rows", `table ${id} would hold more than ${maxTableRows} rows`, id);
    const header = kids.slice(1).find((row) => {
      const v = this.nodes.get(row)?.props.get(HEADER_ROW);
      return v?.type === "bool" && v.value;
    });
    return header === undefined ? undefined : new Refusal("misplaced", `node ${header} is where its element may not be`, header);
  }
}
