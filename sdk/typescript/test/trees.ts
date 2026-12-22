// Trees for tests: the description of a retained tree, and random descriptions from a seed.

import { element, type Desc, type Props } from "../src/build.js";
import { box, button, checkbox, form, option, radio_group, select, switch_, text, text_area, text_input } from "../src/elements.js";
import { elementOfTag, propOfTag, type Tree } from "../src/tree.js";
import { enumName, length, rgba, type Value } from "../src/values.js";
import { ENUMS, PROPERTIES, type EnumName, type PropName } from "../src/vocab.js";

/** What an author gives for value `v`. */
export function given(v: Value): unknown {
  switch (v.type) {
    case "bool":
    case "string":
    case "count":
      return v.value;
    case "length":
      return length(v.value, enumName("unit", v.unit) as keyof typeof ENUMS.unit);
    case "color":
      return rgba(v.rgba >>> 24, (v.rgba >>> 16) & 0xff, (v.rgba >>> 8) & 0xff, v.rgba & 0xff);
    case "enum":
      return enumName(v.enum, v.value);
  }
}

/** The description of `tree` (whose elements are all known). */
export function descOf(tree: Tree): Desc {
  const of = (id: number): Desc => {
    const node = tree.get(id)!;
    const name = elementOfTag(node.kind.element);
    if (name === undefined) throw new Error(`node ${id} is of an unknown element`);
    const props: Record<string, unknown> = {};
    for (const [tag, v] of node.props) props[propOfTag(tag)!] = given(v);
    return element(name, props as Props, node.children === undefined ? (node.text ?? "") : node.children.map(of));
  };
  return of(tree.root);
}

/** A small, fast, seeded generator (mulberry32). */
export function rng(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const WORDS = ["a", "b", "go", "list", "row", "é", "😀", "x\"y", "<&>", "", " ", "\n"];

/** A random value for `prop`. */
function value(r: () => number, prop: PropName): unknown {
  const p = PROPERTIES[prop] as { type: string; enum?: EnumName };
  const pick = <T>(xs: readonly T[]) => xs[Math.floor(r() * xs.length)]!;
  switch (p.type) {
    case "bool":
      return r() < 0.5;
    case "string":
      return pick(WORDS);
    case "length": {
      const kinds = [() => Math.floor(r() * 40), () => r() * 100, () => pick([0, 0.1, 0.5, 1e-30, 3.4e38, 16777217, 1 / 3])];
      return length(pick(kinds)(), "px");
    }
    case "color":
      return rgba(Math.floor(r() * 256), Math.floor(r() * 256), Math.floor(r() * 256), pick([255, Math.floor(r() * 256)]));
    case "count":
      return pick([0, 1, 127, 128, 300, 0xffff_ffff, Math.floor(r() * 1000)]);
    case "enum":
      return pick(Object.keys(ENUMS[p.enum!]));
    default:
      throw new Error(p.type);
  }
}

/** Random properties: few, sometimes a key. */
function props(r: () => number, keys: string[]): Props {
  const names = Object.keys(PROPERTIES) as PropName[];
  const out: Record<string, unknown> = {};
  const n = Math.floor(r() * 4);
  for (let i = 0; i < n; i++) {
    const name = names[Math.floor(r() * names.length)]!;
    // A control's name is its own (`control` below); the edit count is the producer's to write.
    if (name !== "key" && name !== "name" && name !== "edits") out[name] = value(r, name);
  }
  if (r() < 0.4) out.key = keys[Math.floor(r() * keys.length)]!;
  return out as Props;
}

/** A random control, button or list, with a name of its own: a list with its options. */
function control(r: () => number, keys: string[], name: string): Desc {
  const p = { ...props(r, keys), name };
  const words = () => WORDS[Math.floor(r() * WORDS.length)]!;
  const options = () => Array.from({ length: Math.floor(r() * 4) }, (_, i) => option(words(), { ...props(r, keys), value: `v${i}` }));
  const kinds = [
    () => text_input(words(), p),
    () => text_area(words(), p),
    () => checkbox(p, text(words())),
    () => switch_(p, box({}, text(words()))),
    () => button(p, text(words())),
    () => radio_group({ ...p, value: `v${Math.floor(r() * 4)}` }, ...options()),
    () => select({ ...p, value: `v${Math.floor(r() * 4)}` }, ...options()),
  ];
  return kinds[Math.floor(r() * kinds.length)]!();
}

/** A random form of controls, none of them inside another form. */
function randomForm(r: () => number, keys: string[], controls: number): Desc {
  return form(props(r, keys), ...Array.from({ length: controls }, (_, i) => (r() < 0.3 ? box({}, control(r, keys, `c${i}`)) : control(r, keys, `c${i}`))));
}

/** A random description of at most `budget` nodes and `depth` levels. */
export function randomDesc(r: () => number, budget = 30, depth = 5): Desc {
  const keys = ["k1", "k2", "k3", "k4"];
  let left = budget;
  const make = (d: number): Desc => {
    left -= 1;
    if (left > 8 && r() < 0.1) {
      const controls = Math.floor(r() * 4);
      left -= controls * 5;
      return randomForm(r, keys, controls);
    }
    if (d >= depth || left <= 0 || r() < 0.3) return text(WORDS[Math.floor(r() * WORDS.length)]!, props(r, keys));
    const kids: Desc[] = [];
    const n = Math.floor(r() * 5);
    for (let i = 0; i < n && left > 0; i++) kids.push(make(d + 1));
    return box(props(r, keys), ...kids);
  };
  // The root is a box, so a patch can keep it.
  left -= 1;
  const kids: Desc[] = [];
  const n = 1 + Math.floor(r() * 4);
  for (let i = 0; i < n && left > 0; i++) kids.push(make(2));
  return box(props(r, keys), ...kids);
}

/** `desc` changed a little at random: children moved, dropped, added, properties and text changed. */
export function mutate(r: () => number, desc: Desc): Desc {
  const go = (d: Desc): Desc => {
    if (typeof d.content === "string") {
      const p = r() < 0.1 ? { ...props(r, ["k1", "k2"]), name: d.props.name } : d.props;
      return element(d.element, p, r() < 0.2 ? `${d.content}!` : d.content);
    }
    // What a list, a label or a form holds is its own: only its properties change, and in a form the order.
    if (d.element !== "box") {
      const kids = d.element === "form" && r() < 0.5 ? [...d.content].reverse() : d.content;
      return element(d.element, r() < 0.3 ? { ...props(r, ["k1", "k2"]), name: d.props.name, value: d.props.value } : d.props, kids);
    }
    let kids = d.content.map(go);
    if (r() < 0.3 && kids.length > 1) kids = [...kids].reverse();
    if (r() < 0.2 && kids.length > 0) kids = kids.filter((_, i) => i !== Math.floor(r() * kids.length));
    if (r() < 0.2) kids = [...kids, randomDesc(r, 4, 2)];
    if (r() < 0.1 && kids.length > 2) kids = [kids[kids.length - 1]!, ...kids.slice(0, -1)];
    return box(r() < 0.2 ? props(r, ["k1", "k2", "k3"]) : d.props, ...kids);
  };
  return go(desc);
}
