// Templates (`docs/VIEW.md`, section 20): a subtree said once, with numbered holes for what differs
// from use to use, and the uses that fill them. A list of a thousand rows holds the same boxes,
// styles and links a thousand times; with a template a batch says them once, then of each row only
// what is its own.
//
// A producer does this by itself for the rows of lists, when it is told that its reader knows how
// (`rows.ts`). For a batch that is written by hand, `Template.of` finds the template several
// described nodes are uses of, and `values` what a use fills it with to be one of them. What a
// reader makes of them is in `expand.ts`.

import { valuesOf, type Desc } from "./build.js";
import { ViewError } from "./errors.js";
import { templateProblem } from "./expand.js";
import { DEFAULT_LIMITS, type Limits } from "./limits.js";
import { skippable, TEXT_SLOT, type PropEntry } from "./ops.js";
import { kindOf, propOfTag, type NodeKind } from "./tags.js";
import { fitsProperty, sameValue, valueLength, type HoleValue, type Value } from "./values.js";
import { ELEMENTS, PROPERTIES } from "./vocab.js";
import { isU32 } from "./wire.js";

/** A place of a template that each use fills with a value of its own: the number of its hole, from 1. */
export interface Hole {
  readonly hole: number;
}

/** The type of a value that fills a hole: that of the property it goes into, or a string for a text. */
export type HoleType = HoleValue["type"];

/** A property of a template's node: one with its value, in every use, or one whose value a hole gives. */
export type PropSlot = PropEntry | (Hole & { readonly tag: number });

/** A node of a template. */
export interface TemplateNode {
  /** How deep it is in the template. The first node is at 0, and is the only one that is; any other is at most one deeper than the node before it, and its parent is the last node before it that is one less deep. */
  readonly depth: number;
  /** Its element tag (not zero). */
  readonly element: number;
  /** The element tag to draw instead when the reader does not know `element`; 0 for none. */
  readonly fallback: number;
  /** Its text, if the template says one: the same in every use, or a hole. */
  readonly text?: string | Hole | undefined;
  /** Its properties, in ascending tag order. */
  readonly props: readonly PropSlot[];
}

/** Where a new subtree goes: it is the tree, its first node the root, or it is under a node, at an index among its children. */
export type Attach = "root" | { readonly parent: number; readonly index: number };

/** A use of a template: the nodes it creates. */
export interface TemplateUse {
  /** The template's id. */
  readonly template: number;
  /** The id of the template's first node. The others have the ids after it, in the order of the template's nodes, which is document order. */
  readonly first: number;
  /** Where the first node goes. */
  readonly attach: Attach;
  /** What fills each hole, the first being hole 1. */
  readonly values: readonly HoleValue[];
}

/** The type a hole in the property of tag `tag` has, or in the text (`TEXT_SLOT`); `undefined` when this vocabulary cannot tell. */
function typeIn(tag: number): HoleType | undefined {
  if (tag === TEXT_SLOT) return "string";
  const prop = propOfTag(tag);
  return prop === undefined ? undefined : PROPERTIES[prop].type;
}

function bad(text: string): ViewError {
  return new ViewError("bad_template", text);
}

/**
 * A subtree said once, with numbered holes for what differs from use to use. Its nodes make one
 * subtree and its holes are numbered from 1 with none left out, each of one type, however it was
 * made.
 */
export class Template {
  /** Its nodes, in document order. */
  readonly nodes: readonly TemplateNode[];
  /** The type of the value each hole takes, the first being hole 1; `undefined` for a hole that only properties this vocabulary does not have are given, which takes any. */
  readonly holes: readonly (HoleType | undefined)[];
  /** @internal Where each node goes: its parent, by its place among the nodes, and its index there. The first node's is not looked at. */
  readonly places: readonly (readonly [number, number])[];
  /** @internal What it says of each place of a `Flat` with its shape. */
  readonly slots: readonly Slot[];

  /** The template of `nodes`, with as many holes as the highest they have. A refusal says what a reader would refuse of it. */
  constructor(nodes: readonly TemplateNode[]) {
    // The last node and those it is in, each with how many children it has: what the next can go under.
    const open: { readonly place: number; children: number }[] = [];
    const places: [number, number][] = [];
    const holes = new Map<number, HoleType | undefined>();
    const take = (tag: number, hole: number) => {
      if (!isU32(hole) || hole === 0) throw new ViewError("hole_out_of_range", `holes are numbered from 1: there is no hole ${hole}`);
      const [type, known] = [typeIn(tag), holes.get(hole)];
      if (type !== undefined && known !== undefined && type !== known) throw bad(`hole ${hole} is in places that take different types`);
      holes.set(hole, known ?? type);
    };
    nodes.forEach(({ depth, element, text, props }, place) => {
      if (!isU32(depth) || (depth === 0) !== (place === 0) || depth > open.length) throw bad(`no node can be at depth ${depth} there`);
      open.length = depth;
      const above = open.at(-1);
      places.push(above === undefined ? [0, 0] : [above.place, above.children++]);
      open.push({ place, children: 0 });
      if (element === 0) throw new ViewError("zero_element", "an element tag is never 0");
      if (typeof text === "object") take(TEXT_SLOT, text.hole);
      let last = TEXT_SLOT;
      for (const p of props) {
        if (p.tag <= last) throw new ViewError("properties_out_of_order", `property tag ${p.tag} is not after ${last}`);
        last = p.tag;
        const prop = propOfTag(p.tag);
        if (prop === undefined && !skippable(p.tag)) throw new ViewError("unknown_property", `property tag ${p.tag} may not be skipped`);
        if ("hole" in p) take(p.tag, p.hole);
        else if (prop !== undefined && "value" in p && !fitsProperty(prop, p.value)) throw new ViewError("bad_value", `property \`${prop}\` does not take that value`);
      }
    });
    if (nodes.length === 0) throw bad("it has no nodes");
    let hole = 1;
    while (holes.has(hole)) hole += 1;
    if (hole <= holes.size) throw bad(`no node has hole ${hole}`);
    this.nodes = [...nodes];
    this.holes = Array.from({ length: holes.size }, (_, i) => holes.get(i + 1));
    this.places = places;
    this.slots = nodes.flatMap(({ text = "", props }): Slot[] => [
      typeof text === "string" ? { fixed: text } : text,
      ...props.map((p): Slot => ("hole" in p ? p : "value" in p ? { fixed: p.value } : "later")),
    ]);
  }

  /**
   * The template each of `descs` is a use of: what is the same in all of them is fixed, and what
   * differs is a hole, each a hole of its own, numbered in document order. `undefined` when there
   * is none: they are not alike (a node of one has another element than the same node of another,
   * other children, or other properties, whatever their values), there are none of them, or it
   * would be past `limits`. A value that is none of its property is refused, as in a render.
   */
  static of(descs: Iterable<Desc>, limits: Limits = DEFAULT_LIMITS): Template | undefined {
    const flats: Flat[] = [];
    for (const desc of descs) {
      const flat = flatOf(desc, limits.maxTemplateNodes);
      if (flat === undefined) return undefined;
      flats.push(flat);
    }
    const [one, ...others] = flats;
    if (one === undefined || !others.every((flat) => sameShape(flat.shape, one.shape))) return undefined;
    return ofAlike(one.shape, flats.map((flat) => flat.given), undefined, limits);
  }

  /** What a use fills the holes with to be `desc`. `undefined` when no use of it is, within `limits`: `desc` is not like the template, or has something else where that is the same in every use. */
  values(desc: Desc, limits: Limits = DEFAULT_LIMITS): HoleValue[] | undefined {
    const flat = flatOf(desc, this.nodes.length);
    return flat !== undefined && sameShape(flat.shape, shapeOf(this)) ? valuesIn(this, flat.given, limits) : undefined;
  }
}

// ---- making one from described nodes --------------------------------------------------------

/** What a node has in one place of a `Flat`: its text, or the value of a property. */
export type Given = string | Value;

/**
 * A subtree in two halves: what its nodes are, and what they have. Two subtrees with the same
 * `shape` have the same elements in the same places, and each node of one has a value for the same
 * properties as that node of the other. So their `given` go side by side, and a template of both
 * says what is the same there and has holes for the rest.
 */
export interface Flat {
  /** For each node, in document order: its depth, its element and fallback tags, how many properties it has, and the tag of each. */
  readonly shape: number[];
  /** For each node its text, empty when it has none, then the value of each of its properties. */
  readonly given: Given[];
}

/** Takes the next node into `flat`: its depth, what it is, its text (empty for none) and its properties, in ascending tag order. */
export function addNode(flat: Flat, depth: number, kind: NodeKind, text: string, props: readonly (readonly [number, Value])[]): void {
  flat.shape.push(depth, kind.element, kind.fallback, props.length);
  flat.given.push(text);
  for (const [tag, value] of props) {
    flat.shape.push(tag);
    flat.given.push(value);
  }
}

/** `desc`, but for the count a control's writes are based on, which is never a description's. `undefined` past `most` nodes, or when the content of one is not what its element holds. */
function flatOf(desc: Desc, most: number): Flat | undefined {
  const flat: Flat = { shape: [], given: [] };
  const stack: [number, Desc][] = [[0, desc]];
  for (let nodes = 0; stack.length > 0; nodes++) {
    const [depth, d] = stack.pop()!;
    const { tag, content } = ELEMENTS[d.element];
    if (nodes >= most || (content === "text") !== (typeof d.content === "string")) return undefined;
    const props = [...valuesOf(d.props)].sort((a, b) => a[0] - b[0]);
    addNode(flat, depth, kindOf(tag, 0), typeof d.content === "string" ? d.content : "", props);
    if (typeof d.content === "string") continue;
    for (let i = d.content.length - 1; i >= 0; i--) stack.push([depth + 1, d.content[i]!]);
  }
  return flat;
}

function sameShape(a: readonly number[], b: readonly number[]): boolean {
  return a.length === b.length && a.every((n, i) => n === b[i]);
}

function sameGiven(a: Given, b: Given): boolean {
  return typeof a === "string" || typeof b === "string" ? a === b : sameValue(a, b);
}

/** What a template says of one place of a `Flat`: the same in every use, a hole, or a property or a value this vocabulary does not have, which nothing it describes has. */
export type Slot = { readonly fixed: Given } | Hole | "later";

/** The shape of what the uses of `template` are. */
function shapeOf({ nodes }: Template): number[] {
  return nodes.flatMap(({ depth, element, fallback, props }) => [depth, element, fallback, props.length, ...props.map((p) => p.tag)]);
}

/**
 * The template of what has the shape `shape` and is given each of `given`: a hole for what differs
 * from one of them to another, or from what `known`, a template of the same shape, says, and for
 * each hole that one has. `undefined` when there are none, or past `limits`.
 */
export function ofAlike(shape: readonly number[], given: readonly (readonly Given[])[], known: Template | undefined, limits: Limits): Template | undefined {
  const [one, ...others] = given;
  if (one === undefined) return undefined;
  let holes = 0;
  /** The hole of the place `i`, if it is one. */
  const hole = (i: number): Hole | undefined => {
    const [slot, first] = [known?.slots[i], one[i]!];
    const says = slot === undefined || (slot !== "later" && "fixed" in slot && sameGiven(slot.fixed, first));
    if (says && others.every((other) => sameGiven(other[i]!, first))) return undefined;
    holes += 1;
    return { hole: holes };
  };
  const nodes: TemplateNode[] = [];
  let at = 0;
  for (let i = 0; i < shape.length; ) {
    const [depth, element, fallback, count] = shape.slice(i, i + 4) as [number, number, number, number];
    const text = hole(at) ?? ((one[at] as string) || undefined);
    at += 1;
    const props = shape.slice(i + 4, i + 4 + count).map((tag): PropSlot => {
      const slot = hole(at);
      const value = one[at] as Value;
      at += 1;
      return slot === undefined ? { tag, value } : { tag, ...slot };
    });
    nodes.push({ depth, element, fallback, text, props });
    i += 4 + count;
  }
  const template = new Template(nodes);
  // Whatever id it gets.
  return templateProblem(0xffff_ffff, template, limits) === undefined ? template : undefined;
}

/** `Template.values` of what has the shape of `template` and is given `given`. */
export function valuesIn(template: Template, given: readonly Given[], limits: Limits): HoleValue[] | undefined {
  const values: (HoleValue | undefined)[] = template.holes.map(() => undefined);
  for (const [i, slot] of template.slots.entries()) {
    const here = given[i]!;
    if (slot === "later") return undefined;
    if ("fixed" in slot) {
      if (!sameGiven(slot.fixed, here)) return undefined;
      continue;
    }
    const value = holeOf(here);
    const filled = values[slot.hole - 1];
    // A hole that is in several places takes one value.
    if (valueLength(value) > limits.maxHoleBytes || (filled !== undefined && !sameHole(filled, value))) return undefined;
    values[slot.hole - 1] = value;
  }
  // Each hole is in a place of the template, so each has its value.
  return values as HoleValue[];
}

/** What a hole is filled with to give `given`. */
function holeOf(given: Given): HoleValue {
  if (typeof given === "string") return { type: "string", value: given };
  return given.type === "enum" ? { type: "enum", value: given.value } : given;
}

function sameHole(a: HoleValue, b: HoleValue): boolean {
  if (a.type === "enum" || b.type === "enum") return a.type === b.type && (a as { value: number }).value === (b as { value: number }).value;
  return sameValue(a, b);
}
