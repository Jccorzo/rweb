// Generated from crates/rweb-view/vocabulary.json by scripts/generate-vocabulary.ts. Do not edit:
// change the vocabulary file and run `npm run generate`.

import { element, type Desc, type Props } from "./build.js";
import { length, type Length } from "./values.js";

/** A box: lays out its children in its flow. */
export function box(props: Props = {}, ...children: Desc[]): Desc {
  return element("box", props, children);
}

/** A string, drawn as text (never markup). */
export function text(text: string, props: Props = {}): Desc {
  return element("text", props, text);
}

/** A length of `value` in px: Pixels. */
export function px(value: number): Length {
  return length(value, "px");
}
