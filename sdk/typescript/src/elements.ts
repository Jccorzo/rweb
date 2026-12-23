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

/** A paragraph: its children are inline runs (`text`, `strong`, `emphasis`, `code`, `link`), which flow and wrap as one text. */
export function paragraph(props: Props = {}, ...children: Desc[]): Desc {
  return element("paragraph", props, children);
}

/** A heading of the level its `heading_level` says; its children are inline runs, as a paragraph's. */
export function heading(props: Props = {}, ...children: Desc[]): Desc {
  return element("heading", props, children);
}

/** A run of strong text in a paragraph or heading. */
export function strong(text: string, props: Props = {}): Desc {
  return element("strong", props, text);
}

/** A run of emphasized text in a paragraph or heading. */
export function emphasis(text: string, props: Props = {}): Desc {
  return element("emphasis", props, text);
}

/** A run of code in a paragraph or heading. */
export function code(text: string, props: Props = {}): Desc {
  return element("code", props, text);
}

/** A run of text in a paragraph or heading that leads to its `href`: the browser follows it, and the page is not asked. */
export function link(text: string, props: Props = {}): Desc {
  return element("link", props, text);
}

/** The image at its `src`, in a box of its `image_width` and `image_height`; its text is its alternative text (empty for a decoration). */
export function image(text: string, props: Props = {}): Desc {
  return element("image", props, text);
}

/** A box that leads, as a whole, to its `href`: the browser follows it, and the page is not asked. */
export function link_box(props: Props = {}, ...children: Desc[]): Desc {
  return element("link_box", props, children);
}

/** A button around its label that shows or hides the node its `toggles` names, or opens or closes it when that is a dialog, popover or menu: the browser carries it out, and the page hears of it only when its `report` says so. Its state is `checked`: on while the node is shown. */
export function disclosure(props: Props = {}, ...children: Desc[]): Desc {
  return element("disclosure", props, children);
}

/** A box whose content scrolls inside it along its `scroll_axis`: the reader says where it is scrolled to, and the page is not told. */
export function scroll(props: Props = {}, ...children: Desc[]): Desc {
  return element("scroll", props, children);
}

/** A long list: it says how many rows it has (`total_rows`) and about how high one is (`row_height`), and holds only some of them, each a `row`, in order; a list that does not hold all of them has a `list_rest` after them (docs/VIEW.md, section 16). */
export function list(props: Props = {}, ...children: Desc[]): Desc {
  return element("list", props, children);
}

/** A row of a list: a box, at the place its `row_index` says. */
export function row(props: Props = {}, ...children: Desc[]): Desc {
  return element("row", props, children);
}

/** What a list says where only the rows it holds are shown: that they are not all, and a link to the others if there is one. A reader that asks for the rows it needs does not draw it. */
export function list_rest(props: Props = {}, ...children: Desc[]): Desc {
  return element("list_rest", props, children);
}

/** A box shown over the page, in its middle, while the disclosure that toggles it is on: nothing outside it can be used until it is closed (docs/VIEW.md, section 18). */
export function dialog(props: Props = {}, ...children: Desc[]): Desc {
  return element("dialog", props, children);
}

/** A box shown over the page beside its `anchor` while the disclosure that toggles it is on. A press outside it closes it. */
export function popover(props: Props = {}, ...children: Desc[]): Desc {
  return element("popover", props, children);
}

/** A popover of things to do, its items: the arrow keys, Home, End and first letters move among them, and activating one closes it. */
export function menu(props: Props = {}, ...children: Desc[]): Desc {
  return element("menu", props, children);
}

/** Text to read, and the root of a content page: blocks one below the other (paragraphs, headings, item lists, quotes, code blocks, tables, rules, figures, images), with nothing in them that the user acts on but the links (docs/VIEW.md, section 19). */
export function article(props: Props = {}, ...children: Desc[]): Desc {
  return element("article", props, children);
}

/** A bulleted list, or a numbered one when it has a `list_start`: its children are items. */
export function item_list(props: Props = {}, ...children: Desc[]): Desc {
  return element("item_list", props, children);
}

/** An item of an item list: its children are blocks. */
export function item(props: Props = {}, ...children: Desc[]): Desc {
  return element("item", props, children);
}

/** A quotation: its children are blocks. */
export function quote(props: Props = {}, ...children: Desc[]): Desc {
  return element("quote", props, children);
}

/** Code, as it is written: its text, in lines, with its white space, of the `language` it says. */
export function code_block(text: string, props: Props = {}): Desc {
  return element("code_block", props, text);
}

/** A table: its children are its rows. It has as many columns as its longest row has cells, and a shorter row ends with empty ones. */
export function table(props: Props = {}, ...children: Desc[]): Desc {
  return element("table", props, children);
}

/** A row of a table: its children are its cells. The first may be the table's header (`header_row`). */
export function table_row(props: Props = {}, ...children: Desc[]): Desc {
  return element("table_row", props, children);
}

/** A cell of a table's row: its children are blocks. */
export function table_cell(props: Props = {}, ...children: Desc[]): Desc {
  return element("table_cell", props, children);
}

/** A line across the page, between two parts of a text. It has no children. */
export function rule(props: Props = {}, ...children: Desc[]): Desc {
  return element("rule", props, children);
}

/** A picture or another block with its caption: its paragraphs are the caption. */
export function figure(props: Props = {}, ...children: Desc[]): Desc {
  return element("figure", props, children);
}

/** The image at its `src`, of a size that is not known before its bytes are there (an `image` says its size); its text is its alternative text. Without a `src` it is that text. */
export function picture(text: string, props: Props = {}): Desc {
  return element("picture", props, text);
}

/** A run of struck-through text in a paragraph or heading. */
export function struck(text: string, props: Props = {}): Desc {
  return element("struck", props, text);
}

/** A length of `value` in px: Pixels. */
export function px(value: number): Length {
  return length(value, "px");
}
