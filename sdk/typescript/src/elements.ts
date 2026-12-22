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

/** A form: groups the controls under it; a submitting button in it, or Enter in one of its single-line inputs, sends its submit event. */
export function form(props: Props = {}, ...children: Desc[]): Desc {
  return element("form", props, children);
}

/** A button around its label: sends a click when clickable, or its form's submit when it submits; neither while disabled or pending. */
export function button(props: Props = {}, ...children: Desc[]): Desc {
  return element("button", props, children);
}

/** A single-line text input; its text is the value the producer writes (rule of ownership: docs/VIEW.md, section 14). */
export function text_input(text: string, props: Props = {}): Desc {
  return element("text_input", props, text);
}

/** A multi-line text input; its text is the value the producer writes. */
export function text_area(text: string, props: Props = {}): Desc {
  return element("text_area", props, text);
}

/** A checkbox with its label (the children); its state is `checked`. */
export function checkbox(props: Props = {}, ...children: Desc[]): Desc {
  return element("checkbox", props, children);
}

/** An on and off switch with its label (the children); its state is `checked`. */
export function switch_(props: Props = {}, ...children: Desc[]): Desc {
  return element("switch", props, children);
}

/** A group of radio choices: its children are options, its state the `value` of the one chosen. */
export function radio_group(props: Props = {}, ...children: Desc[]): Desc {
  return element("radio_group", props, children);
}

/** A choice of one option out of a list: its children are options, its state the `value` of the one chosen. */
export function select(props: Props = {}, ...children: Desc[]): Desc {
  return element("select", props, children);
}

/** One choice of a select or radio group: its text is its label, its `value` what a change and a submit carry. */
export function option(text: string, props: Props = {}): Desc {
  return element("option", props, text);
}

/** A length of `value` in px: Pixels. */
export function px(value: number): Length {
  return length(value, "px");
}
