// Describing a tree: plain functions that return plain values. A description has no ids; the
// producer gives them. The builders for each element (`box`, `text`, ...) are generated from
// the vocabulary into `elements.ts`; they all come here.

import { ViewError } from "./errors.js";
import { toValue, type Value } from "./values.js";
import { ELEMENTS, PROPERTIES, type ElementName, type PropName, type PropValues } from "./vocab.js";

/** A node's properties, by name: each takes the value its vocabulary type says. An absent (or `undefined`) property is not set. */
export type Props = { readonly [P in PropName]?: PropValues[P] | undefined };

/** A node as an author describes it: its element, its properties, and its children or its text, as its element holds. */
export interface Desc {
  readonly element: ElementName;
  readonly props: Props;
  /** Children for an element that holds children, text for one that holds text. */
  readonly content: readonly Desc[] | string;
}

/**
 * A node of element `name` with `props` and `content` (children or text, as the element
 * holds). Refused (`content_mismatch`) when the content is not what the element holds, and
 * (`unknown_name`) for an element the vocabulary does not have. Property values are checked
 * when the tree is produced, where the node can be named.
 */
export function element(name: ElementName, props: Props, content: readonly Desc[] | string): Desc {
  if (!Object.hasOwn(ELEMENTS, name)) throw new ViewError("unknown_name", `the vocabulary has no element \`${String(name)}\``);
  const holds = ELEMENTS[name].content;
  if ((holds === "text") !== (typeof content === "string")) {
    throw new ViewError("content_mismatch", `element \`${name}\` holds ${holds}`);
  }
  return Object.freeze({ element: name, props, content });
}

/** The values `props` sets, by their properties' tags and in the form a tree holds them, but for the count a control's writes are based on, which is its producer's to keep. Refused when one is no value of its property. */
export function valuesOf(props: Props): Map<number, Value> {
  const out = new Map<number, Value>();
  for (const [name, given] of Object.entries(props)) {
    if (given === undefined) continue;
    if (!Object.hasOwn(PROPERTIES, name)) throw new ViewError("unknown_name", `the vocabulary has no property \`${name}\``);
    out.set(PROPERTIES[name as PropName].tag, toValue(name as PropName, given));
  }
  out.delete(PROPERTIES.edits.tag);
  return out;
}
