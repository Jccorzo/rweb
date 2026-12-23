// Trees for tests: the description of a retained tree, and random descriptions from a seed.

import { element, type Desc, type Props } from "../src/build.js";
import {
  article, box, button, checkbox, code, code_block, dialog, disclosure, emphasis, figure, form, heading, image, item, item_list, link, link_box, list, list_rest, menu, option, paragraph, picture, popover, quote, radio_group, row, rule, scroll, select, strong, struck, switch_, table, table_cell, table_row, text, text_area, text_input,
} from "../src/elements.js";
import { elementOfTag, propOfTag, type Tree } from "../src/tree.js";
import { enumName, length, rgba, type Value } from "../src/values.js";
import { ENUMS, MAX_QUIET_TIME, PROPERTIES, type EnumName, type PropName } from "../src/vocab.js";

/** What an author gives for value `v`. */
export function given(v: Value): unknown {
  switch (v.type) {
    case "bool":
    case "string":
    case "url":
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

const URLS = ["/", "/a?b='1'&c=2#d", "https://shop.test/x", "mailto:a@b.test", "?q"];
/** Keys a page may bind. */
const SHORTCUTS = ["k", "shift-k", "secondary-k", "secondary-shift-k", "secondary-enter", "?", "1", "secondary-/"];
const WORDS = ["a", "b", "go", "list", "row", "é", "😀", "x\"y", "<&>", "", " ", "\n"];

/** A random value for `prop`. */
function value(r: () => number, prop: PropName): unknown {
  const p = PROPERTIES[prop] as { type: string; enum?: EnumName };
  const pick = <T>(xs: readonly T[]) => xs[Math.floor(r() * xs.length)]!;
  switch (p.type) {
    case "bool":
      return r() < 0.5;
    case "string":
      if (prop === "shortcut") return pick(SHORTCUTS);
      return pick(WORDS);
    case "length": {
      const kinds = [() => Math.floor(r() * 40), () => r() * 100, () => pick([0, 0.1, 0.5, 1e-30, 3.4e38, 16777217, 1 / 3])];
      return length(pick(kinds)(), "px");
    }
    case "color":
      return rgba(Math.floor(r() * 256), Math.floor(r() * 256), Math.floor(r() * 256), pick([255, Math.floor(r() * 256)]));
    case "url":
      return pick(URLS);
    case "count":
      if (prop === "heading_level") return 1 + Math.floor(r() * 6);
      if (prop.endsWith("_opacity")) return Math.floor(r() * 101);
      if (prop === "quiet_time") return Math.floor(r() * (MAX_QUIET_TIME + 1));
      if (prop === "image_width" || prop === "image_height" || prop === "row_height") return 1 + Math.floor(r() * 8192);
      if (prop === "total_rows") return Math.floor(r() * 1_000_001);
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

/** A random paragraph or heading, image, or card that is a link. */
function written(r: () => number, keys: string[]): Desc {
  const words = () => WORDS[Math.floor(r() * WORDS.length)]!;
  const url = () => URLS[Math.floor(r() * URLS.length)]!;
  const runs = () => {
    const kinds = [text, strong, emphasis, code, struck, (t: string, p: Props) => link(t, { ...p, href: url() })];
    return Array.from({ length: Math.floor(r() * 5) }, () => kinds[Math.floor(r() * kinds.length)]!(words(), props(r, keys)));
  };
  const kinds = [
    () => paragraph(props(r, keys), ...runs()),
    () => heading({ ...props(r, keys), heading_level: 1 + Math.floor(r() * 6) }, ...runs()),
    () => image(words(), { ...props(r, keys), src: url(), image_width: 1 + Math.floor(r() * 300), image_height: 40 }),
    () => link_box({ ...props(r, keys), href: url() }, text(words())),
  ];
  return kinds[Math.floor(r() * kinds.length)]!();
}

/** A random scroll container, or a long list that holds some of its rows and says so. */
function long(r: () => number, keys: string[]): Desc {
  const words = () => WORDS[Math.floor(r() * WORDS.length)]!;
  if (r() < 0.3) return scroll(props(r, keys), text(words()), box(props(r, keys)));
  const total_rows = Math.floor(r() * 9);
  // Each with an id of its own or none: a list may not hold one twice.
  const rows = Array.from({ length: total_rows }, (_, row_index) => row_index).filter(() => r() < 0.5);
  const kids = rows.map((row_index) => row({ ...props(r, []), key: r() < 0.3 ? `row${row_index}` : undefined, row_index }, text(words())));
  const rest = rows.length < total_rows || r() < 0.3 ? [list_rest(props(r, keys), text(words()))] : [];
  return list({ ...props(r, keys), total_rows, row_height: 1 + Math.floor(r() * 100) }, ...kids, ...rest);
}

/** A random text to read: an article of blocks, or one of them by itself. */
function blocks(r: () => number, keys: string[]): Desc {
  const words = () => WORDS[Math.floor(r() * WORDS.length)]!;
  // Nothing in an article is acted on, and only a table's first row is its header.
  const p = () => ({ ...props(r, keys), clickable: undefined, header_row: undefined, toggles: undefined });
  const some = (n: number, make: (i: number) => Desc) => Array.from({ length: Math.floor(r() * n) }, (_, i) => make(i));
  const said = () => paragraph(p(), text(words()), struck(words(), p()));
  const cells = () => some(4, () => table_cell(p(), said()));
  const block = (deep: number): Desc => {
    const kinds = [
      said,
      () => code_block(words(), p()),
      () => rule(p()),
      () => picture(words(), r() < 0.5 ? p() : { ...p(), src: "/a.png" }),
      () => figure(p(), picture(words(), { src: "/b.png" }), said()),
      () => table(p(), ...some(4, (i) => table_row({ ...p(), header_row: i === 0 && r() < 0.5 ? true : undefined }, ...cells()))),
      () => item_list(p(), ...some(3, () => item(p(), block(deep + 1)))),
      () => quote(p(), block(deep + 1)),
    ];
    return kinds[Math.floor(r() * (deep < 3 ? kinds.length : 4))]!();
  };
  return r() < 0.5 ? block(0) : article(p(), ...some(4, () => block(0)));
}

/** The properties of `d` that its element or its place needs: they stay when the others change. */
function kept(d: Desc): Props {
  const { name, value, href, src, heading_level, image_width, image_height, total_rows, row_height, row_index, header_row } = d.props;
  return { name, value, href, src, heading_level, image_width, image_height, total_rows, row_height, row_index, header_row };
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
    if (left > 8 && r() < 0.15) {
      left -= 5;
      return written(r, keys);
    }
    if (left > 8 && r() < 0.1) {
      left -= 7;
      return long(r, keys);
    }
    if (left > 8 && r() < 0.15) {
      left -= 8;
      return blocks(r, keys);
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
  // At most one disclosure in a tree, for the key it names is of one node: with what it toggles in a form, whose children stay.
  if (budget === 30 && r() < 0.4) {
    const panel = [paragraph, box, dialog, popover, menu][Math.floor(r() * 5)]!;
    const beside = r() < 0.5 ? undefined : "label";
    const label = { ...props(r, keys), ...(beside === undefined ? {} : { key: beside }), toggles: "panel" };
    kids.push(form({}, disclosure(label, text("more")), panel({ ...props(r, keys), key: "panel", anchor: beside }, text("hidden"))));
  }
  return box(props(r, keys), ...kids);
}

/** `desc` changed a little at random: children moved, dropped, added, properties and text changed. */
export function mutate(r: () => number, desc: Desc): Desc {
  const go = (d: Desc): Desc => {
    if (typeof d.content === "string") {
      const p = r() < 0.1 ? { ...props(r, ["k1", "k2"]), ...kept(d) } : d.props;
      return element(d.element, p, r() < 0.2 ? `${d.content}!` : d.content);
    }
    // What a list, a label, a text, a link or a form holds is its own: only its properties change, and in a form or a text the order.
    if (d.element !== "box") {
      const kids = ["form", "paragraph", "heading"].includes(d.element) && r() < 0.5 ? [...d.content].reverse() : d.content;
      return element(d.element, r() < 0.3 ? { ...props(r, ["k1", "k2"]), ...kept(d) } : d.props, kids);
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
