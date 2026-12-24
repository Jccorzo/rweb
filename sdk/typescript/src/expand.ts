// What a reader makes of templates (`docs/VIEW.md`, section 20): it writes a batch out before it
// applies any of it, each use as the operations a snapshot has for the same nodes. So there is
// one form of a batch that changes a tree, and nothing after this knows a template was used.

import { ViewError, type ViewErrorCode } from "./errors.js";
import type { Limits } from "./limits.js";
import { entryLength, holeLength, nodeLength, opLength, payloadLength, slotLength, type Op, type PropEntry } from "./ops.js";
import { propOfTag } from "./tags.js";
import type { Template, TemplateUse } from "./template.js";
import { urlProblem } from "./url.js";
import { enumName, readEntry, valueLength, writeValue, type HoleValue } from "./values.js";
import { OPERATIONS, PROPERTIES, type EnumName } from "./vocab.js";
import { ByteWriter, isU32, ulebLength, utf8Length } from "./wire.js";

/** An operation as a tree applies it: none that is about a template. */
export type PlainOp = Exclude<Op, { readonly op: "template" | "use_template" }>;

function isPlain(op: Op): op is PlainOp {
  return op.op !== "template" && op.op !== "use_template";
}

/** What is wrong with a record, and where in it, in bytes from its start. */
export interface Problem {
  readonly code: ViewErrorCode;
  readonly text: string;
  readonly at: number;
}

/** A batch with every use of a template written out: the one form of it that is applied. */
export interface Plain {
  readonly ops: readonly PlainOp[];
  /** For each operation, the offset in the batch of the record it comes from. */
  readonly offsets: readonly number[];
  /** Whether operation `i` is that record itself, and not one of those a use stands for. */
  readonly sent: (i: number) => boolean;
  /** The templates the batch declares. */
  readonly declared: ReadonlyMap<number, Template>;
}

const NONE: ReadonlyMap<number, Template> = new Map();

/** The batch `ops`, whose records take `lengths` bytes, for a tree that has the templates `known`. Refused as a reader of its bytes refuses it, with the offset of what is wrong. */
export function writeOut(ops: readonly Op[], lengths: readonly number[], known: ReadonlyMap<number, Template>, limits: Limits): Plain {
  let next = 0;
  const starts = lengths.map((len) => (next += len) - len);
  if (ops.every(isPlain)) return { ops, offsets: starts, sent: () => true, declared: NONE };
  // What the bytes of a record say of themselves, before anything is made of any of them.
  ops.forEach((op, i) => {
    const p = op.op === "template" ? templateProblem(op.id, op.template, limits) : op.op === "use_template" ? useProblem(op, limits) : undefined;
    if (p !== undefined) throw new ViewError(p.code, p.text, { offset: starts[i]! + p.at });
  });
  const writing = new Writing(known, limits);
  const written = new Set<number>();
  ops.forEach((op, i) => {
    writing.offset = starts[i]!;
    if (op.op === "template") writing.declare(op.id, op.template);
    else if (op.op === "use_template") {
      written.add(starts[i]!);
      writing.use(op);
    } else writing.push(op);
  });
  const { offsets } = writing;
  return { ops: writing.ops, offsets, sent: (i) => !written.has(offsets[i]!), declared: writing.declared };
}

/** What a reader finds wrong with the bytes of the record that declares `template` as `id`, besides what makes nodes no template. */
export function templateProblem(id: number, template: Template, limits: Limits): Problem | undefined {
  const size = payloadLength({ op: "template", id, template });
  let at = ulebLength(OPERATIONS.template.tag) + ulebLength(size);
  if (size > limits.maxTemplateBytes) return { code: "template_too_large", text: `the template is ${size} bytes, over the limit of ${limits.maxTemplateBytes}`, at: 0 };
  const { nodes, holes } = template;
  at += ulebLength(id);
  if (holes.length > limits.maxTemplateHoles) return { code: "too_many_holes", text: `the template has more than ${limits.maxTemplateHoles} holes`, at };
  at += ulebLength(holes.length);
  for (const [i, node] of nodes.entries()) {
    if (i === limits.maxTemplateNodes) return { code: "too_many_template_nodes", text: `the template has more than ${limits.maxTemplateNodes} nodes`, at };
    const { depth, element, fallback, text, props } = node;
    const length = nodeLength(node);
    let slot = at + ulebLength(length) + ulebLength(depth) + ulebLength(element) + ulebLength(fallback);
    if (typeof text === "string") {
      const bytes = utf8Length(text);
      // After the tag, the zero that says it is the same in every use, and its length.
      const value = slot + 2 + ulebLength(bytes);
      if (!text.isWellFormed()) return { code: "invalid_utf8", text: "the text holds a lone surrogate", at: value };
      if (bytes > limits.maxTextBytes) return { code: "text_too_long", text: `the text is ${bytes} bytes, over the limit of ${limits.maxTextBytes}`, at: value };
      slot = value + bytes;
    } else if (text !== undefined) slot += 1 + ulebLength(text.hole);
    for (const p of props) {
      const prop = propOfTag(p.tag);
      if (prop !== undefined && !("hole" in p)) {
        const d = readEntry(prop, p, limits);
        if ("code" in d) return { ...d, at: slot + slotLength(p) - entryLength(p) + d.at };
      }
      slot += slotLength(p);
    }
    at += ulebLength(length) + length;
  }
  return undefined;
}

/** What a reader finds wrong with the bytes of the record of `use`, whatever its template is. */
function useProblem(use: Op & { readonly op: "use_template" }, limits: Limits): Problem | undefined {
  // Where the values start.
  let at = opLength(use) - use.values.reduce((n, v) => n + holeLength(v), 0);
  for (const [i, v] of use.values.entries()) {
    if (i === limits.maxTemplateHoles) return { code: "too_many_holes", text: `the use has more than ${limits.maxTemplateHoles} values`, at };
    const next = at + holeLength(v);
    const bad = (text: string): Problem => ({ code: "bad_hole_value", text, at: next - valueLength(v) });
    switch (v.type) {
      case "string":
      case "url": {
        const bytes = utf8Length(v.value);
        if (bytes > limits.maxHoleBytes) return { ...bad(`the value of hole ${i + 1} is ${bytes} bytes, over the limit of ${limits.maxHoleBytes}`), code: "hole_too_long" };
        if (!v.value.isWellFormed()) return { ...bad(`the value of hole ${i + 1} holds a lone surrogate`), code: "invalid_utf8" };
        const why = v.type === "url" ? urlProblem(v.value) : undefined;
        if (why !== undefined) return bad(`the value of hole ${i + 1} is not a URL it may be: ${why}`);
        break;
      }
      case "length":
        if (!Number.isFinite(v.value) || v.value < 0 || Object.is(v.value, -0)) return bad("a length is finite and not negative");
        break;
      default:
        break;
    }
    at = next;
  }
  return undefined;
}

/** A batch being written out. */
class Writing {
  readonly ops: PlainOp[] = [];
  readonly offsets: number[] = [];
  readonly declared = new Map<number, Template>();
  /** Where the record that is written out starts. */
  offset = 0;
  /** The bytes of `ops`. */
  private bytes = 0;

  constructor(
    /** The templates of the batches before. */
    private readonly known: ReadonlyMap<number, Template>,
    private readonly limits: Limits,
  ) {}

  private refused(code: ViewErrorCode, text: string): ViewError {
    return new ViewError(code, text, { offset: this.offset });
  }

  declare(id: number, template: Template): void {
    if (this.known.has(id) || this.declared.has(id)) throw this.refused("template_exists", `template ${id} exists`);
    if (this.known.size + this.declared.size >= this.limits.maxTemplates) throw this.refused("too_many_templates", `the tree has more than ${this.limits.maxTemplates} templates`);
    this.declared.set(id, template);
  }

  /** Refuses `more` bytes that do not fit. */
  private room(more: number): void {
    const bytes = this.bytes + more;
    if (bytes > this.limits.maxBatchBytes) throw this.refused("batch_too_large", `the batch is ${bytes} bytes written out, over the limit of ${this.limits.maxBatchBytes}`);
  }

  push(op: PlainOp): void {
    if (this.ops.length >= this.limits.maxOps) throw this.refused("too_many_ops", `the batch is more than ${this.limits.maxOps} records written out`);
    const length = opLength(op);
    this.room(length);
    this.bytes += length;
    this.ops.push(op);
    this.offsets.push(this.offset);
  }

  /** Writes out a use: for each node of its template, in document order, the operations of a snapshot (`docs/VIEW.md`, section 7). */
  use({ template, first, attach, values }: TemplateUse): void {
    const t = this.declared.get(template) ?? this.known.get(template);
    if (t === undefined) throw this.refused("no_such_template", `there is no template ${template}`);
    if (values.length !== t.holes.length) throw this.refused("hole_count", `template ${template} has ${t.holes.length} holes, and the use ${values.length} values`);
    for (const [i, v] of values.entries()) {
      const type = t.holes[i];
      if (type !== undefined && type !== v.type) throw this.refused("hole_mistyped", `hole ${i + 1} of template ${template} takes a ${type}, not a ${v.type}`);
    }
    if (!isU32(first + t.nodes.length - 1)) throw this.refused("integer_too_large", "the ids of its nodes go past the last there is");
    const lengths = values.map(valueLength);
    for (const [place, { element, fallback, text, props }] of t.nodes.entries()) {
      const id = first + place;
      this.push({ op: "create", id, element, fallback });
      let bytes = 0;
      const set = props.map((p): PropEntry => {
        // A value may be said once and stand in many places: each is counted before it is made.
        bytes += "hole" in p ? lengths[p.hole - 1]! : entryLength(p);
        this.room(bytes);
        return "hole" in p ? entryOf(p.tag, values[p.hole - 1]!) : p;
      });
      if (set.length > 0) this.push({ op: "set", id, props: set });
      const filled = typeof text === "object" ? values[text.hole - 1]! : undefined;
      // The hole of a text takes a string, so a value of another type does not get here.
      const says = typeof text === "string" ? text : filled?.type === "string" ? filled.value : "";
      if (says !== "") this.push({ op: "text", id, text: says });
      if (place > 0) {
        const [above, index] = t.places[place]!;
        this.push({ op: "insert", parent: first + above, index, child: id });
      } else if (attach === "root") this.push({ op: "root", id });
      else this.push({ op: "insert", parent: attach.parent, index: attach.index, child: id });
    }
  }
}

/** The property record `v` makes of property `tag`, as a `set` would carry it: bytes where this vocabulary has no such property, or no such value of it. */
function entryOf(tag: number, v: HoleValue): PropEntry {
  const prop = propOfTag(tag);
  if (prop !== undefined) {
    if (v.type === "enum") {
      const { enum: of } = PROPERTIES[prop] as { readonly enum?: EnumName };
      if (of !== undefined && enumName(of, v.value) !== undefined) return { tag, value: { type: "enum", enum: of, value: v.value } };
    } else if (v.type !== "length" || enumName("unit", v.unit) !== undefined) return { tag, value: v };
  }
  const w = new ByteWriter();
  writeValue(w, v);
  return { tag, raw: w.finish() };
}
