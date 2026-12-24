// What the numbers of the vocabulary stand for: the element or the property of a tag, and what a
// node of an element tag is.

import { ELEMENTS, PROPERTIES, type ElementName, type PropName } from "./vocab.js";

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
