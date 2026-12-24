// Operations as records (`docs/VIEW.md`, section 2): tag, length, payload, written in their
// shortest form. This module writes exactly the operations it is given; whether a reader would
// accept them in a batch is the tree's to say (`Tree.applySnapshot`, `Tree.applyPatch`), and
// the producer only writes batches its own tree has accepted.

import { ViewError } from "./errors.js";
import type { PropSlot, Template, TemplateNode, TemplateUse } from "./template.js";
import { valueLength, writeValue, type HoleValue, type Value } from "./values.js";
import { OPERATIONS } from "./vocab.js";
import { ByteWriter, isU32, ulebLength, utf8, utf8Length } from "./wire.js";

/** One property record of a `set`: a value, or bytes as they are (a property this vocabulary does not know, or a value it cannot represent). */
export type PropEntry =
  | { readonly tag: number; readonly value: Value }
  | { readonly tag: number; readonly raw: Uint8Array };

/** One operation of a batch. Ids are non-zero unsigned 32-bit integers. */
export type Op =
  | { readonly op: "create"; readonly id: number; readonly element: number; readonly fallback: number }
  | { readonly op: "set"; readonly id: number; readonly props: readonly PropEntry[] }
  | { readonly op: "clear"; readonly id: number; readonly tags: readonly number[] }
  | { readonly op: "text"; readonly id: number; readonly text: string }
  | { readonly op: "insert"; readonly parent: number; readonly index: number; readonly child: number }
  | { readonly op: "remove"; readonly id: number }
  | { readonly op: "root"; readonly id: number }
  /** Declares a template, for the uses of it in this batch and in later ones (`docs/VIEW.md`, section 20). It draws nothing. */
  | { readonly op: "template"; readonly id: number; readonly template: Template }
  /** Creates the nodes of a template and puts them in the tree. A tree applies the plain operations it stands for. */
  | ({ readonly op: "use_template" } & TemplateUse)
  /** A record this vocabulary does not know, kept as its tag and payload. */
  | { readonly op: "unknown"; readonly tag: number; readonly payload: Uint8Array };

/** Whether record tag `tag` may be skipped by a reader that does not know it (odd tags). */
export function skippable(tag: number): boolean {
  return tag % 2 === 1;
}

/** The record tag of `op`. */
export function opTag(op: Op): number {
  return op.op === "unknown" ? op.tag : OPERATIONS[op.op].tag;
}

function id(n: number): number {
  if (!isU32(n) || n === 0) throw new ViewError("zero_id", `a node id is a non-zero unsigned 32-bit integer, not ${n}`);
  return n;
}

function u32(n: number, what: string): number {
  if (!isU32(n)) throw new ViewError("integer_too_large", `${what} is an unsigned 32-bit integer, not ${n}`);
  return n;
}

function templateId(n: number): number {
  if (!isU32(n) || n === 0) throw new ViewError("zero_id", `a template's id is a non-zero unsigned 32-bit integer, not ${n}`);
  return n;
}

/** @internal How many bytes the value of `p` takes. */
export function entryLength(p: PropEntry): number {
  return "raw" in p ? p.raw.length : valueLength(p.value);
}

function writeEntry(w: ByteWriter, p: PropEntry): void {
  if ("raw" in p) w.bytes(p.raw);
  else writeValue(w, p.value);
}

/** How many bytes `len` bytes take after their number. */
function sized(len: number): number {
  return ulebLength(len) + len;
}

/** @internal The tag a slot of a template's node has for the text: no property's, and before every one. */
export const TEXT_SLOT = 0;

/** What stands for the hole in a slot whose value is the same in every use. */
const FIXED = 0;

/** @internal How many bytes a property of a template's node takes. */
export function slotLength(p: PropSlot): number {
  const tag = ulebLength(u32(p.tag, "a property tag"));
  return tag + ("hole" in p ? ulebLength(p.hole) : ulebLength(FIXED) + sized(entryLength(p)));
}

/** @internal How many bytes a node of a template takes, after its length. */
export function nodeLength({ depth, element, fallback, text, props }: TemplateNode): number {
  let n = ulebLength(depth) + ulebLength(u32(element, "an element tag")) + ulebLength(u32(fallback, "a fallback tag"));
  if (typeof text === "string") n += ulebLength(TEXT_SLOT) + ulebLength(FIXED) + sized(utf8Length(text));
  else if (text !== undefined) n += ulebLength(TEXT_SLOT) + ulebLength(text.hole);
  for (const p of props) n += slotLength(p);
  return n;
}

/** The byte that says what type a value that fills a hole has. */
const HOLE_TYPES = { bool: 1, length: 2, color: 3, string: 4, url: 5, enum: 6, count: 7 } as const satisfies { readonly [T in HoleValue["type"]]: number };

/** Whether the bytes of `v` come after their number: the others end by themselves. */
function isSized(v: HoleValue): boolean {
  return v.type === "string" || v.type === "url";
}

/** @internal How many bytes a use takes for `v`. */
export function holeLength(v: HoleValue): number {
  const len = valueLength(v);
  return 1 + (isSized(v) ? sized(len) : len);
}

/** How many bytes the payload of `op` takes. */
export function payloadLength(op: Op): number {
  switch (op.op) {
    case "create":
      return ulebLength(id(op.id)) + ulebLength(u32(op.element, "an element tag")) + ulebLength(u32(op.fallback, "a fallback tag"));
    case "set": {
      let n = ulebLength(id(op.id));
      for (const p of op.props) {
        const len = entryLength(p);
        n += ulebLength(u32(p.tag, "a property tag")) + ulebLength(len) + len;
      }
      return n;
    }
    case "clear":
      return op.tags.reduce((n, t) => n + ulebLength(u32(t, "a property tag")), ulebLength(id(op.id)));
    case "text":
      return ulebLength(id(op.id)) + utf8Length(op.text);
    case "insert":
      return ulebLength(id(op.parent)) + ulebLength(u32(op.index, "an index")) + ulebLength(id(op.child));
    case "remove":
    case "root":
      return ulebLength(id(op.id));
    case "template": {
      const { nodes, holes } = op.template;
      return nodes.reduce((n, node) => n + sized(nodeLength(node)), ulebLength(templateId(op.id)) + ulebLength(holes.length));
    }
    case "use_template": {
      const at = op.attach === "root" ? ulebLength(0) : ulebLength(id(op.attach.parent)) + ulebLength(u32(op.attach.index, "an index"));
      return op.values.reduce((n, v) => n + holeLength(v), ulebLength(templateId(op.template)) + ulebLength(id(op.first)) + at);
    }
    case "unknown":
      return op.payload.length;
  }
}

/** How many bytes the record of `op` takes. */
export function opLength(op: Op): number {
  const len = payloadLength(op);
  return ulebLength(u32(opTag(op), "a record tag")) + ulebLength(len) + len;
}

/** Appends the record of `op`. */
export function writeOp(w: ByteWriter, op: Op): void {
  if (op.op === "text" && !op.text.isWellFormed()) {
    throw new ViewError("invalid_utf8", "the text holds a lone surrogate, which UTF-8 cannot carry", { node: op.id });
  }
  w.uleb(opTag(op)).uleb(payloadLength(op));
  switch (op.op) {
    case "create":
      w.uleb(op.id).uleb(op.element).uleb(op.fallback);
      return;
    case "set":
      w.uleb(op.id);
      for (const p of op.props) {
        w.uleb(p.tag).uleb(entryLength(p));
        writeEntry(w, p);
      }
      return;
    case "clear":
      w.uleb(op.id);
      for (const t of op.tags) w.uleb(t);
      return;
    case "text":
      w.uleb(op.id).bytes(utf8(op.text));
      return;
    case "insert":
      w.uleb(op.parent).uleb(op.index).uleb(op.child);
      return;
    case "remove":
    case "root":
      w.uleb(op.id);
      return;
    case "template":
      w.uleb(op.id).uleb(op.template.holes.length);
      for (const n of op.template.nodes) writeNode(w, n);
      return;
    case "use_template":
      w.uleb(op.template).uleb(op.first);
      if (op.attach === "root") w.uleb(0);
      else w.uleb(op.attach.parent).uleb(op.attach.index);
      for (const v of op.values) {
        w.u8(HOLE_TYPES[v.type]);
        if (isSized(v)) w.uleb(valueLength(v));
        writeValue(w, v);
      }
      return;
    case "unknown":
      w.bytes(op.payload);
      return;
  }
}

/** Appends node `n` of a template: its length, then the node. */
function writeNode(w: ByteWriter, n: TemplateNode): void {
  w.uleb(nodeLength(n)).uleb(n.depth).uleb(n.element).uleb(n.fallback);
  if (typeof n.text === "string") {
    const text = utf8(n.text);
    w.uleb(TEXT_SLOT).uleb(FIXED).uleb(text.length).bytes(text);
  } else if (n.text !== undefined) w.uleb(TEXT_SLOT).uleb(n.text.hole);
  for (const p of n.props) {
    w.uleb(p.tag);
    if ("hole" in p) w.uleb(p.hole);
    else {
      w.uleb(FIXED).uleb(entryLength(p));
      writeEntry(w, p);
    }
  }
}

/** The bytes of `ops`, in order: the records, nothing between them. */
export function encodeOps(ops: readonly Op[]): Uint8Array {
  const w = new ByteWriter(64 * Math.max(ops.length, 1));
  for (const op of ops) writeOp(w, op);
  return w.finish();
}
