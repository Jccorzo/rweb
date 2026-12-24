// Generated from crates/rweb-view/vocabulary.json by scripts/generate-vocabulary.ts. Do not edit:
// change the vocabulary file and run `npm run generate`.

import type { Color, Length } from "./values.js";

/** The vocabulary level of this table: what a page built with it needs at most. */
export const LEVEL = 7;

/** The schemes a URL that is not relative may have, in lower case. */
export const URL_SCHEMES: readonly string[] = ["http", "https", "mailto"];
/** The characters a URL holds as they are, besides ASCII letters and digits. */
export const URL_CHARACTERS = "-._~:/?#[]@!$&'()*+,;=%";

/** The operations: record tags of a batch. */
export const OPERATIONS = {
  /** Creates a detached node: its id, its element tag and a fallback element tag (0 for none). */
  create: { tag: 2, level: 1, payload: "id element fallback" },
  /** Sets properties of a node: its id, then property records in ascending tag order. */
  set: { tag: 4, level: 1, payload: "id properties" },
  /** Clears properties of a node: its id, then property tags in ascending order. */
  clear: { tag: 6, level: 1, payload: "id tags" },
  /** Sets the text of a text node: its id, then the text (the rest of the payload). */
  text: { tag: 8, level: 1, payload: "id string" },
  /** Inserts a node as a child at an index, moving it if it already has a parent. */
  insert: { tag: 10, level: 1, payload: "parent index child" },
  /** Removes a node and its whole subtree. */
  remove: { tag: 12, level: 1, payload: "id" },
  /** Makes a node without a parent the root. */
  root: { tag: 14, level: 1, payload: "id" },
  /** Declares a template, a subtree with numbered holes for what differs from use to use: its id, how many holes it has, then its nodes in document order (docs/VIEW.md, section 20). It draws nothing by itself. */
  template: { tag: 16, level: 7, payload: "id holes nodes" },
  /** Creates the nodes of a template, with ids counted up from the first, and attaches them: the template's id, the first node's id, where it goes, then a value for each hole. */
  use_template: { tag: 18, level: 7, payload: "template first attach values" },
} as const;

/** The name of an operation. */
export type OperationName = keyof typeof OPERATIONS;

/** The elements: what a node is, and for some, the element a reader that does not know them draws instead. */
export const ELEMENTS = {
  /** A box: lays out its children in its flow. */
  box: { tag: 1, level: 1, content: "children" },
  /** A string, drawn as text (never markup). */
  text: { tag: 2, level: 1, content: "text" },
  /** A form: groups the controls under it; a submitting button in it, or Enter in one of its single-line inputs, sends its submit event. */
  form: { tag: 3, level: 3, content: "children", fallback: "box" },
  /** A button around its label: sends a click when clickable, or its form's submit when it submits; neither while disabled or pending. */
  button: { tag: 4, level: 3, content: "children", fallback: "box" },
  /** A single-line text input; its text is the value the producer writes (rule of ownership: docs/VIEW.md, section 14). */
  text_input: { tag: 5, level: 3, content: "text", fallback: "text" },
  /** A multi-line text input; its text is the value the producer writes. */
  text_area: { tag: 6, level: 3, content: "text", fallback: "text" },
  /** A checkbox with its label (the children); its state is `checked`. */
  checkbox: { tag: 7, level: 3, content: "children", fallback: "box" },
  /** An on and off switch with its label (the children); its state is `checked`. */
  switch: { tag: 8, level: 3, content: "children", fallback: "box" },
  /** A group of radio choices: its children are options, its state the `value` of the one chosen. */
  radio_group: { tag: 9, level: 3, content: "children", fallback: "box" },
  /** A choice of one option out of a list: its children are options, its state the `value` of the one chosen. */
  select: { tag: 10, level: 3, content: "children", fallback: "box" },
  /** One choice of a select or radio group: its text is its label, its `value` what a change and a submit carry. */
  option: { tag: 11, level: 3, content: "text", fallback: "text" },
  /** A paragraph: its children are inline runs (`text`, `strong`, `emphasis`, `code`, `link`), which flow and wrap as one text. */
  paragraph: { tag: 12, level: 4, content: "children", fallback: "box" },
  /** A heading of the level its `heading_level` says; its children are inline runs, as a paragraph's. */
  heading: { tag: 13, level: 4, content: "children", fallback: "box" },
  /** A run of strong text in a paragraph or heading. */
  strong: { tag: 14, level: 4, content: "text", fallback: "text" },
  /** A run of emphasized text in a paragraph or heading. */
  emphasis: { tag: 15, level: 4, content: "text", fallback: "text" },
  /** A run of code in a paragraph or heading. */
  code: { tag: 16, level: 4, content: "text", fallback: "text" },
  /** A run of text in a paragraph or heading that leads to its `href`: the browser follows it, and the page is not asked. */
  link: { tag: 17, level: 4, content: "text", fallback: "text" },
  /** The image at its `src`, in a box of its `image_width` and `image_height`; its text is its alternative text (empty for a decoration). */
  image: { tag: 18, level: 4, content: "text", fallback: "text" },
  /** A box that leads, as a whole, to its `href`: the browser follows it, and the page is not asked. */
  link_box: { tag: 19, level: 4, content: "children", fallback: "box" },
  /** A button around its label that shows or hides the node its `toggles` names, or opens or closes it when that is a dialog, popover or menu: the browser carries it out, and the page hears of it only when its `report` says so. Its state is `checked`: on while the node is shown. */
  disclosure: { tag: 20, level: 5, content: "children", fallback: "box" },
  /** A box whose content scrolls inside it along its `scroll_axis`: the reader says where it is scrolled to, and the page is not told. */
  scroll: { tag: 24, level: 5, content: "children", fallback: "box" },
  /** A long list: it says how many rows it has (`total_rows`) and about how high one is (`row_height`), and holds only some of them, each a `row`, in order; a list that does not hold all of them has a `list_rest` after them (docs/VIEW.md, section 16). */
  list: { tag: 25, level: 5, content: "children", fallback: "box" },
  /** A row of a list: a box, at the place its `row_index` says. */
  row: { tag: 26, level: 5, content: "children", fallback: "box" },
  /** What a list says where only the rows it holds are shown: that they are not all, and a link to the others if there is one. A reader that asks for the rows it needs does not draw it. */
  list_rest: { tag: 27, level: 5, content: "children", fallback: "box" },
  /** A box shown over the page, in its middle, while the disclosure that toggles it is on: nothing outside it can be used until it is closed (docs/VIEW.md, section 18). */
  dialog: { tag: 28, level: 6, content: "children", fallback: "box" },
  /** A box shown over the page beside its `anchor` while the disclosure that toggles it is on. A press outside it closes it. */
  popover: { tag: 29, level: 6, content: "children", fallback: "box" },
  /** A popover of things to do, its items: the arrow keys, Home, End and first letters move among them, and activating one closes it. */
  menu: { tag: 30, level: 6, content: "children", fallback: "box" },
  /** Text to read, and the root of a content page: blocks one below the other (paragraphs, headings, item lists, quotes, code blocks, tables, rules, figures, images), with nothing in them that the user acts on but the links (docs/VIEW.md, section 19). */
  article: { tag: 32, level: 6, content: "children", fallback: "box" },
  /** A bulleted list, or a numbered one when it has a `list_start`: its children are items. */
  item_list: { tag: 33, level: 6, content: "children", fallback: "box" },
  /** An item of an item list: its children are blocks. */
  item: { tag: 34, level: 6, content: "children", fallback: "box" },
  /** A quotation: its children are blocks. */
  quote: { tag: 35, level: 6, content: "children", fallback: "box" },
  /** Code, as it is written: its text, in lines, with its white space, of the `language` it says. */
  code_block: { tag: 36, level: 6, content: "text", fallback: "text" },
  /** A table: its children are its rows. It has as many columns as its longest row has cells, and a shorter row ends with empty ones. */
  table: { tag: 37, level: 6, content: "children", fallback: "box" },
  /** A row of a table: its children are its cells. The first may be the table's header (`header_row`). */
  table_row: { tag: 38, level: 6, content: "children", fallback: "box" },
  /** A cell of a table's row: its children are blocks. */
  table_cell: { tag: 39, level: 6, content: "children", fallback: "box" },
  /** A line across the page, between two parts of a text. It has no children. */
  rule: { tag: 40, level: 6, content: "children", fallback: "box" },
  /** A picture or another block with its caption: its paragraphs are the caption. */
  figure: { tag: 41, level: 6, content: "children", fallback: "box" },
  /** The image at its `src`, of a size that is not known before its bytes are there (an `image` says its size); its text is its alternative text. Without a `src` it is that text. */
  picture: { tag: 42, level: 6, content: "text", fallback: "text" },
  /** A run of struck-through text in a paragraph or heading. */
  struck: { tag: 43, level: 6, content: "text", fallback: "text" },
} as const;

/** The name of an element. */
export type ElementName = keyof typeof ELEMENTS;

/** The enumerated values, by enum, each with its number. */
export const ENUMS = {
  /** The unit of a length. */
  unit: {
    /** Pixels. */
    px: { value: 0, level: 1 },
  },
  /** How a box lays out its children. */
  flow: {
    /** One after another, top to bottom. */
    block: { value: 0, level: 1 },
    /** A flex row. */
    row: { value: 1, level: 1 },
    /** A flex column. */
    column: { value: 2, level: 1 },
  },
  /** Where a flex box places its children on the cross axis. */
  align: {
    /** Centered. */
    center: { value: 0, level: 1 },
  },
  /** How a flex box spreads its children along the main axis. */
  justify: {
    /** The free space between the children. */
    between: { value: 0, level: 1 },
    /** The children centered. */
    center: { value: 1, level: 1 },
  },
  /** The pointer shape over a node. */
  cursor: {
    /** A pointing hand. */
    pointer: { value: 0, level: 1 },
  },
  /** What a node is, for assistive technology. */
  role: {
    /** Something that acts when activated. */
    button: { value: 0, level: 1 },
    /** A message that needs attention, such as a failure shown in place. */
    alert: { value: 1, level: 1 },
    /** A text input, single-line or multi-line. */
    textbox: { value: 2, level: 3 },
    /** A checkbox. */
    checkbox: { value: 3, level: 3 },
    /** An on and off switch. */
    switch: { value: 4, level: 3 },
    /** A group of radio choices. */
    radiogroup: { value: 5, level: 3 },
    /** One radio choice. */
    radio: { value: 6, level: 3 },
    /** A select: one choice out of a list. */
    combobox: { value: 7, level: 3 },
    /** One choice of a select. */
    option: { value: 8, level: 3 },
    /** A form. */
    form: { value: 9, level: 3 },
  },
  /** How the host answered a command, in a guest's response record. */
  outcome: {
    /** Done: the body is the command's answer. */
    ok: { value: 0, level: 2 },
    /** It failed: the body is a message (UTF-8). */
    error: { value: 1, level: 2 },
    /** A capability check refused it (denied, revoked, too many prompts): the body is a message (UTF-8). */
    refused: { value: 2, level: 2 },
    /** The host does not carry out this command: the body is empty. */
    unsupported: { value: 3, level: 2 },
    /** The server no longer has the schema a call was built with: the body is the server's current schema hash (8 bytes, little-endian) or empty. */
    stale: { value: 4, level: 2 },
    /** The server answered with an error status: the body is the status (an integer), then a message (UTF-8). */
    status: { value: 5, level: 2 },
  },
  /** When a text input reports its value to the page, and whether a disclosure does. */
  report: {
    /** Only in its form's submit (the default); a disclosure never. */
    submit: { value: 0, level: 3 },
    /** When the user is done with it: the focus leaves it, or Enter in a single-line input, after an edit. */
    done: { value: 1, level: 3 },
    /** After every edit. */
    edit: { value: 2, level: 3 },
  },
  /** The one direction a scroll container scrolls in. */
  scroll_axis: {
    /** Up and down (the default). */
    vertical: { value: 0, level: 5 },
    /** From side to side: its children are in a row, each as wide as it asks to be. */
    horizontal: { value: 1, level: 5 },
  },
  /** Which side of its anchor a popover or menu is on. It is on the opposite one when it does not fit there and fits better on that. */
  side: {
    /** Below it (the default). */
    bottom: { value: 0, level: 6 },
    /** Above it. */
    top: { value: 1, level: 6 },
    /** To its right. */
    right: { value: 2, level: 6 },
    /** To its left. */
    left: { value: 3, level: 6 },
  },
  /** Where along the side of its anchor a popover or menu is. */
  side_align: {
    /** Their left edges in line, or their top edges beside it (the default). */
    start: { value: 0, level: 6 },
    /** Their middles in line. */
    center: { value: 1, level: 6 },
    /** Their right edges in line, or their bottom edges beside it. */
    end: { value: 2, level: 6 },
  },
  /** Where a table cell's text is, from side to side. */
  text_align: {
    /** At the left. */
    left: { value: 0, level: 6 },
    /** In the middle. */
    center: { value: 1, level: 6 },
    /** At the right. */
    right: { value: 2, level: 6 },
  },
} as const;

/** The name of an enum. */
export type EnumName = keyof typeof ENUMS;
/** The name of a value of enum `E`. */
export type EnumValueName<E extends EnumName> = keyof (typeof ENUMS)[E] & string;

/** The properties: their tags and value types. */
export const PROPERTIES = {
  /** The author's id for the node; a producer matches nodes between renders by it. */
  key: { tag: 1, level: 1, type: "string" },
  /** The accessible label. */
  label: { tag: 3, level: 1, type: "string" },
  /** The accessible role. */
  role: { tag: 5, level: 1, type: "enum", enum: "role" },
  /** Whether a click on the node is sent to the page as a click event. */
  clickable: { tag: 7, level: 1, type: "bool" },
  /** How the children are laid out (block when absent). */
  flow: { tag: 9, level: 1, type: "enum", enum: "flow" },
  /** Space inside the top edge. */
  padding_top: { tag: 11, level: 1, type: "length" },
  /** Space inside the right edge. */
  padding_right: { tag: 13, level: 1, type: "length" },
  /** Space inside the bottom edge. */
  padding_bottom: { tag: 15, level: 1, type: "length" },
  /** Space inside the left edge. */
  padding_left: { tag: 17, level: 1, type: "length" },
  /** Space between the children of a flex box. */
  gap: { tag: 19, level: 1, type: "length" },
  /** Grows and shrinks from a zero basis to share the parent's free space. */
  grow: { tag: 21, level: 1, type: "bool" },
  /** As wide as the parent's content box. */
  full_width: { tag: 23, level: 1, type: "bool" },
  /** As tall as the parent's content box. */
  full_height: { tag: 25, level: 1, type: "bool" },
  /** Cross-axis placement of the children. */
  align: { tag: 27, level: 1, type: "enum", enum: "align" },
  /** Main-axis spreading of the children. */
  justify: { tag: 29, level: 1, type: "enum", enum: "justify" },
  /** The size of text in the node and its descendants. */
  text_size: { tag: 31, level: 1, type: "length" },
  /** Bold text in the node and its descendants. */
  bold: { tag: 33, level: 1, type: "bool" },
  /** A solid border of this width on every side. */
  border_width: { tag: 35, level: 1, type: "length" },
  /** The radius of the corners. */
  corner_radius: { tag: 37, level: 1, type: "length" },
  /** The pointer shape over the node. */
  cursor: { tag: 39, level: 1, type: "enum", enum: "cursor" },
  /** The background color. */
  background: { tag: 41, level: 1, type: "color" },
  /** The color of text in the node and its descendants. */
  text_color: { tag: 43, level: 1, type: "color" },
  /** The border color. */
  border_color: { tag: 45, level: 1, type: "color" },
  /** A control's name, unique among the controls of its form: what its field in a submit is called. */
  name: { tag: 47, level: 3, type: "string" },
  /** A select's or radio group's chosen option (that option's `value`), as the producer writes it; an option's value. */
  value: { tag: 49, level: 3, type: "string" },
  /** A checkbox's or switch's state, or whether what a disclosure toggles is shown, as the producer writes it (off when absent). */
  checked: { tag: 51, level: 3, type: "bool" },
  /** The edit count of the control the producer last saw (0 when absent): its writes to the control's value are based on it. */
  edits: { tag: 53, level: 3, type: "count" },
  /** A control or button the user cannot use or focus. */
  disabled: { tag: 55, level: 3, type: "bool" },
  /** A text input the user can focus and select in but not edit. */
  read_only: { tag: 57, level: 3, type: "bool" },
  /** A control the user is told must be filled in (shown; the page decides what a submit without it means). */
  required: { tag: 59, level: 3, type: "bool" },
  /** The hint a text input shows while it is empty. */
  placeholder: { tag: 61, level: 3, type: "string" },
  /** The most characters (Unicode scalar values) the user can give a text input. */
  max_length: { tag: 63, level: 3, type: "count" },
  /** A button shown busy: it sends nothing until the producer clears it. */
  pending: { tag: 65, level: 3, type: "bool" },
  /** A button that submits its form instead of sending a click. */
  submits: { tag: 67, level: 3, type: "bool" },
  /** When a text input reports its value to the page (`submit` when absent). */
  report: { tag: 69, level: 3, type: "enum", enum: "report" },
  /** Where a `link` or `link_box` leads. Both must have one. */
  href: { tag: 71, level: 4, type: "url" },
  /** A heading's level, 1 to 6. Every heading must have one. */
  heading_level: { tag: 73, level: 4, type: "count" },
  /** Where an image's bytes are. Every image must have one. */
  src: { tag: 75, level: 4, type: "url" },
  /** An image's own width, in pixels: its box has it before the bytes arrive. Every image must have one. */
  image_width: { tag: 77, level: 4, type: "count" },
  /** An image's own height, in pixels: its box has it before the bytes arrive. Every image must have one. */
  image_height: { tag: 79, level: 4, type: "count" },
  /** The background color while the pointer is over the node. */
  hover_background: { tag: 81, level: 5, type: "color" },
  /** The color of text while the pointer is over the node. */
  hover_text_color: { tag: 83, level: 5, type: "color" },
  /** The border color while the pointer is over the node. */
  hover_border_color: { tag: 85, level: 5, type: "color" },
  /** How opaque the node and all in it are, 0 to 100 percent, while the pointer is over the node. */
  hover_opacity: { tag: 87, level: 5, type: "count" },
  /** The background color while the pointer is pressed on the node. */
  pressed_background: { tag: 89, level: 5, type: "color" },
  /** The color of text while the pointer is pressed on the node. */
  pressed_text_color: { tag: 91, level: 5, type: "color" },
  /** The border color while the pointer is pressed on the node. */
  pressed_border_color: { tag: 93, level: 5, type: "color" },
  /** How opaque the node and all in it are, 0 to 100 percent, while the pointer is pressed on the node. */
  pressed_opacity: { tag: 95, level: 5, type: "count" },
  /** The background color while the node has the keyboard focus and the browser shows it. */
  focus_background: { tag: 97, level: 5, type: "color" },
  /** The color of text while the node has the keyboard focus and the browser shows it. */
  focus_text_color: { tag: 99, level: 5, type: "color" },
  /** The border color while the node has the keyboard focus and the browser shows it. */
  focus_border_color: { tag: 101, level: 5, type: "color" },
  /** How opaque the node and all in it are, 0 to 100 percent, while the node has the keyboard focus and the browser shows it. */
  focus_opacity: { tag: 103, level: 5, type: "count" },
  /** The background color while the node is disabled, or a pending button. */
  disabled_background: { tag: 105, level: 5, type: "color" },
  /** The color of text while the node is disabled, or a pending button. */
  disabled_text_color: { tag: 107, level: 5, type: "color" },
  /** The border color while the node is disabled, or a pending button. */
  disabled_border_color: { tag: 109, level: 5, type: "color" },
  /** How opaque the node and all in it are, 0 to 100 percent, while the node is disabled, or a pending button. */
  disabled_opacity: { tag: 111, level: 5, type: "count" },
  /** The `key` of the node a disclosure shows and hides. Every disclosure must have one, and it names one node of the page that is not the disclosure itself, nor around it, nor another disclosure's. */
  toggles: { tag: 113, level: 5, type: "string" },
  /** How long, in milliseconds, the user must not have typed before a text input with `report` `edit` reports what they typed (at once when absent). At most `max_quiet_time`. */
  quiet_time: { tag: 115, level: 5, type: "count" },
  /** The key that activates the node, with its modifiers, while the page has the focus: `secondary-` (command on macOS, control elsewhere) and `shift-`, in that order, before a key of `shortcut_keys`; never one of `reserved_keys`. On a button, a link, a disclosure, a checkbox, a switch or a clickable box. */
  shortcut: { tag: 117, level: 5, type: "string" },
  /** The one direction a scroll container scrolls in (vertical when absent). */
  scroll_axis: { tag: 121, level: 5, type: "enum", enum: "scroll_axis" },
  /** The most a scroll container is high: content longer than it scrolls. */
  max_height: { tag: 123, level: 5, type: "length" },
  /** How many rows a list has, held or not. Every list must say it. */
  total_rows: { tag: 125, level: 5, type: "count" },
  /** About how high a row of a list is, in pixels: the room of a row the reader has not drawn yet. Every list must say it. */
  row_height: { tag: 127, level: 5, type: "count" },
  /** Which of its list's rows a row is, counted from 0. Every row must say it. */
  row_index: { tag: 129, level: 5, type: "count" },
  /** The `key` of the node a popover or menu is beside (the disclosure that toggles it when absent). It names one node of the page that is not the popover itself, nor in it. */
  anchor: { tag: 161, level: 6, type: "string" },
  /** Which side of its anchor a popover or menu is on (below when absent). */
  side: { tag: 163, level: 6, type: "enum", enum: "side" },
  /** Where along that side it is (at the start when absent). */
  side_align: { tag: 165, level: 6, type: "enum", enum: "side_align" },
  /** A dialog that Escape does not close: the user answers it with what is in it, or leaves the page. */
  must_answer: { tag: 167, level: 6, type: "bool" },
  /** A button that closes the dialog, popover or menu it is in when it is activated, whatever else it does. */
  closes: { tag: 169, level: 6, type: "bool" },
  /** A few words on what the node does, shown beside it while the pointer rests on it, or while it has the keyboard focus and the browser shows it. On a button, a disclosure, a link box, a clickable box, a checkbox or a switch. */
  tooltip: { tag: 171, level: 6, type: "string" },
  /** An article's title: what its page is called. */
  title: { tag: 201, level: 6, type: "string" },
  /** The number of an item list's first item: the list is numbered (bulleted when absent). */
  list_start: { tag: 203, level: 6, type: "count" },
  /** What a code block is written in, by its usual name (`rust`, `toml`). */
  language: { tag: 205, level: 6, type: "string" },
  /** A table's first row whose cells say what is in the columns below them. */
  header_row: { tag: 207, level: 6, type: "bool" },
  /** Where a table cell's text is (as the page's text when absent). The cells of a column say the same: a reader may draw a column as its first cell that says it. */
  text_align: { tag: 209, level: 6, type: "enum", enum: "text_align" },
  /** The white space and line breaks in a paragraph's or heading's runs are kept, not collapsed. */
  as_written: { tag: 211, level: 6, type: "bool" },
  /** A run of text that is emphasized too, whatever its element. */
  italic: { tag: 213, level: 6, type: "bool" },
  /** A run of text that is code too, whatever its element. */
  monospace: { tag: 215, level: 6, type: "bool" },
  /** A run of text that is struck through too, whatever its element. */
  strikethrough: { tag: 217, level: 6, type: "bool" },
} as const;

/** The name of a property. */
export type PropName = keyof typeof PROPERTIES;

/** The value each property takes. */
export interface PropValues {
  /** The author's id for the node; a producer matches nodes between renders by it. */
  key: string;
  /** The accessible label. */
  label: string;
  /** The accessible role. */
  role: EnumValueName<"role">;
  /** Whether a click on the node is sent to the page as a click event. */
  clickable: boolean;
  /** How the children are laid out (block when absent). */
  flow: EnumValueName<"flow">;
  /** Space inside the top edge. */
  padding_top: Length;
  /** Space inside the right edge. */
  padding_right: Length;
  /** Space inside the bottom edge. */
  padding_bottom: Length;
  /** Space inside the left edge. */
  padding_left: Length;
  /** Space between the children of a flex box. */
  gap: Length;
  /** Grows and shrinks from a zero basis to share the parent's free space. */
  grow: boolean;
  /** As wide as the parent's content box. */
  full_width: boolean;
  /** As tall as the parent's content box. */
  full_height: boolean;
  /** Cross-axis placement of the children. */
  align: EnumValueName<"align">;
  /** Main-axis spreading of the children. */
  justify: EnumValueName<"justify">;
  /** The size of text in the node and its descendants. */
  text_size: Length;
  /** Bold text in the node and its descendants. */
  bold: boolean;
  /** A solid border of this width on every side. */
  border_width: Length;
  /** The radius of the corners. */
  corner_radius: Length;
  /** The pointer shape over the node. */
  cursor: EnumValueName<"cursor">;
  /** The background color. */
  background: Color;
  /** The color of text in the node and its descendants. */
  text_color: Color;
  /** The border color. */
  border_color: Color;
  /** A control's name, unique among the controls of its form: what its field in a submit is called. */
  name: string;
  /** A select's or radio group's chosen option (that option's `value`), as the producer writes it; an option's value. */
  value: string;
  /** A checkbox's or switch's state, or whether what a disclosure toggles is shown, as the producer writes it (off when absent). */
  checked: boolean;
  /** The edit count of the control the producer last saw (0 when absent): its writes to the control's value are based on it. */
  edits: number;
  /** A control or button the user cannot use or focus. */
  disabled: boolean;
  /** A text input the user can focus and select in but not edit. */
  read_only: boolean;
  /** A control the user is told must be filled in (shown; the page decides what a submit without it means). */
  required: boolean;
  /** The hint a text input shows while it is empty. */
  placeholder: string;
  /** The most characters (Unicode scalar values) the user can give a text input. */
  max_length: number;
  /** A button shown busy: it sends nothing until the producer clears it. */
  pending: boolean;
  /** A button that submits its form instead of sending a click. */
  submits: boolean;
  /** When a text input reports its value to the page (`submit` when absent). */
  report: EnumValueName<"report">;
  /** Where a `link` or `link_box` leads. Both must have one. */
  href: string;
  /** A heading's level, 1 to 6. Every heading must have one. */
  heading_level: number;
  /** Where an image's bytes are. Every image must have one. */
  src: string;
  /** An image's own width, in pixels: its box has it before the bytes arrive. Every image must have one. */
  image_width: number;
  /** An image's own height, in pixels: its box has it before the bytes arrive. Every image must have one. */
  image_height: number;
  /** The background color while the pointer is over the node. */
  hover_background: Color;
  /** The color of text while the pointer is over the node. */
  hover_text_color: Color;
  /** The border color while the pointer is over the node. */
  hover_border_color: Color;
  /** How opaque the node and all in it are, 0 to 100 percent, while the pointer is over the node. */
  hover_opacity: number;
  /** The background color while the pointer is pressed on the node. */
  pressed_background: Color;
  /** The color of text while the pointer is pressed on the node. */
  pressed_text_color: Color;
  /** The border color while the pointer is pressed on the node. */
  pressed_border_color: Color;
  /** How opaque the node and all in it are, 0 to 100 percent, while the pointer is pressed on the node. */
  pressed_opacity: number;
  /** The background color while the node has the keyboard focus and the browser shows it. */
  focus_background: Color;
  /** The color of text while the node has the keyboard focus and the browser shows it. */
  focus_text_color: Color;
  /** The border color while the node has the keyboard focus and the browser shows it. */
  focus_border_color: Color;
  /** How opaque the node and all in it are, 0 to 100 percent, while the node has the keyboard focus and the browser shows it. */
  focus_opacity: number;
  /** The background color while the node is disabled, or a pending button. */
  disabled_background: Color;
  /** The color of text while the node is disabled, or a pending button. */
  disabled_text_color: Color;
  /** The border color while the node is disabled, or a pending button. */
  disabled_border_color: Color;
  /** How opaque the node and all in it are, 0 to 100 percent, while the node is disabled, or a pending button. */
  disabled_opacity: number;
  /** The `key` of the node a disclosure shows and hides. Every disclosure must have one, and it names one node of the page that is not the disclosure itself, nor around it, nor another disclosure's. */
  toggles: string;
  /** How long, in milliseconds, the user must not have typed before a text input with `report` `edit` reports what they typed (at once when absent). At most `max_quiet_time`. */
  quiet_time: number;
  /** The key that activates the node, with its modifiers, while the page has the focus: `secondary-` (command on macOS, control elsewhere) and `shift-`, in that order, before a key of `shortcut_keys`; never one of `reserved_keys`. On a button, a link, a disclosure, a checkbox, a switch or a clickable box. */
  shortcut: string;
  /** The one direction a scroll container scrolls in (vertical when absent). */
  scroll_axis: EnumValueName<"scroll_axis">;
  /** The most a scroll container is high: content longer than it scrolls. */
  max_height: Length;
  /** How many rows a list has, held or not. Every list must say it. */
  total_rows: number;
  /** About how high a row of a list is, in pixels: the room of a row the reader has not drawn yet. Every list must say it. */
  row_height: number;
  /** Which of its list's rows a row is, counted from 0. Every row must say it. */
  row_index: number;
  /** The `key` of the node a popover or menu is beside (the disclosure that toggles it when absent). It names one node of the page that is not the popover itself, nor in it. */
  anchor: string;
  /** Which side of its anchor a popover or menu is on (below when absent). */
  side: EnumValueName<"side">;
  /** Where along that side it is (at the start when absent). */
  side_align: EnumValueName<"side_align">;
  /** A dialog that Escape does not close: the user answers it with what is in it, or leaves the page. */
  must_answer: boolean;
  /** A button that closes the dialog, popover or menu it is in when it is activated, whatever else it does. */
  closes: boolean;
  /** A few words on what the node does, shown beside it while the pointer rests on it, or while it has the keyboard focus and the browser shows it. On a button, a disclosure, a link box, a clickable box, a checkbox or a switch. */
  tooltip: string;
  /** An article's title: what its page is called. */
  title: string;
  /** The number of an item list's first item: the list is numbered (bulleted when absent). */
  list_start: number;
  /** What a code block is written in, by its usual name (`rust`, `toml`). */
  language: string;
  /** A table's first row whose cells say what is in the columns below them. */
  header_row: boolean;
  /** Where a table cell's text is (as the page's text when absent). The cells of a column say the same: a reader may draw a column as its first cell that says it. */
  text_align: EnumValueName<"text_align">;
  /** The white space and line breaks in a paragraph's or heading's runs are kept, not collapsed. */
  as_written: boolean;
  /** A run of text that is emphasized too, whatever its element. */
  italic: boolean;
  /** A run of text that is code too, whatever its element. */
  monospace: boolean;
  /** A run of text that is struck through too, whatever its element. */
  strikethrough: boolean;
}

/** The events: record tags of an event sequence, which readers send back. */
export const EVENTS = {
  /** The node was clicked or activated. */
  click: { tag: 1, level: 1, payload: "none" },
  /** A text input's value as its report mode says: the input's edit count (an integer), then the value (the rest). */
  value: { tag: 3, level: 3, payload: "edits string" },
  /** The user changed a checkbox, switch, radio group or select, or a disclosure that reports: its edit count (an integer), then its new state (docs/VIEW.md, section 14). */
  change: { tag: 5, level: 3, payload: "edits state" },
  /** The user submitted a form: how many named controls it has, then each in tree order: its node id, its name (a string), its edit count and its state. */
  submit: { tag: 7, level: 3, payload: "fields" },
  /** A list needs other rows than it holds, for where the user scrolled to: the first and the last it should hold, counted from 0 (two integers, both included). */
  viewport: { tag: 17, level: 5, payload: "first last" },
  /** The time of a timer came. It is about no node: where other events have a node's id it has the timer's number, that of the request that started it. */
  timer: { tag: 25, level: 6, payload: "none" },
} as const;

/** The name of an event. */
export type EventName = keyof typeof EVENTS;

/** The commands a guest page sends (they share the operations' tag space). */
export const COMMANDS = {
  /** Calls a server function of the page's app on the page's own origin: its name (a string), the schema hash the guest was built with (8 bytes, little-endian), then the argument bytes (the rest). Answered with the function's response body. */
  call: { tag: 15, level: 2, payload: "name schema body", capability: "none" },
  /** A GET of a path on the page's own origin (the rest of the payload). Answered with the body as UTF-8 text. */
  origin_get: { tag: 17, level: 2, payload: "string", capability: "OriginHttp" },
  /** Reads a key of the origin's key-value store (the rest of the payload). Answered with 0 (absent) or 1 followed by the value. */
  store_get: { tag: 19, level: 2, payload: "string", capability: "OriginKvStore" },
  /** Sets a key of the origin's key-value store: the key (a string), then the value (the rest). Answered with an empty body. */
  store_set: { tag: 21, level: 2, payload: "key string", capability: "OriginKvStore" },
  /** Removes a key of the origin's key-value store (the rest of the payload). Answered with an empty body. */
  store_remove: { tag: 23, level: 2, payload: "string", capability: "OriginKvStore" },
  /** Asks the browser to navigate the tab to a target (the rest of the payload): a path on the page's origin or an https URL. Answered with an empty body once the request is queued. */
  navigate: { tag: 25, level: 2, payload: "string", capability: "Navigator" },
  /** Reads the clipboard's text, behind the user's permission. Answered with the text. */
  clipboard_read: { tag: 27, level: 2, payload: "none", capability: "ClipboardRead" },
  /** Puts text (the rest of the payload) on the clipboard, behind the user's permission. Answered with an empty body. */
  clipboard_write: { tag: 29, level: 2, payload: "string", capability: "ClipboardWrite" },
  /** Lets the user pick a file, behind the user's permission. Answered with 0 (cancelled) or 1, the file's name (a string) and its text (the rest). */
  pick_file: { tag: 31, level: 2, payload: "none", capability: "FilePickerRead" },
  /** A GET of an URL on another origin (the rest of the payload), behind the user's permission for that origin; no cookies go or are kept. Answered with the body as UTF-8 text. */
  cross_origin_get: { tag: 33, level: 2, payload: "string", capability: "CrossOriginHttp" },
  /** Asks to be called again after a time: the milliseconds (an integer; fewer than 100 count as 100), then 0 for once or 1 for every time as many pass (a byte). Each time is a timer event. Answered with an empty body when the timer is done: after its one event, or once it is stopped. */
  start_timer: { tag: 47, level: 6, payload: "ms repeats", capability: "none" },
  /** Stops a timer: the number of the request that started it (an integer). No event of it comes after. Answered with an empty body, also when it was done already. */
  stop_timer: { tag: 49, level: 6, payload: "timer", capability: "none" },
} as const;

/** The states a node's look may differ in, in the order they are laid over each other. */
export const STATES = ["focus", "hover", "pressed", "disabled"] as const;
/** The style properties each state may set, each by a property `<state>_<style>`. */
export const STATE_STYLES = ["background", "text_color", "border_color", "opacity"] as const;
/** The longest `quiet_time` a text input may ask for, in milliseconds. */
export const MAX_QUIET_TIME = 10000;
/** The keys a `shortcut` may name, with or without `shift-`. */
export const SHORTCUT_KEYS: readonly string[] = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s", "t", "u", "v", "w", "x", "y", "z", "enter"];
/** The keys a `shortcut` may name by the character they type, so without `shift-`. */
export const TYPED_SHORTCUT_KEYS: readonly string[] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "/", "?"];
/** The keys a page may not bind, each with who does something with it. */
export const RESERVED_KEYS: ReadonlyMap<string, "browser" | "page" | "web"> = new Map([
  ["secondary-t", "browser"],
  ["secondary-w", "browser"],
  ["secondary-r", "browser"],
  ["secondary-.", "browser"],
  ["secondary-[", "browser"],
  ["secondary-]", "browser"],
  ["alt-left", "browser"],
  ["alt-right", "browser"],
  ["secondary-l", "browser"],
  ["secondary-f", "browser"],
  ["secondary-alt-i", "browser"],
  ["secondary-c", "browser"],
  ["secondary-x", "browser"],
  ["secondary-v", "browser"],
  ["secondary-a", "browser"],
  ["secondary-q", "browser"],
  ["escape", "browser"],
  ["up", "page"],
  ["down", "page"],
  ["pageup", "page"],
  ["pagedown", "page"],
  ["space", "page"],
  ["shift-space", "page"],
  ["home", "page"],
  ["end", "page"],
  ["secondary-up", "page"],
  ["secondary-down", "page"],
  ["tab", "page"],
  ["shift-tab", "page"],
  ["enter", "page"],
  ["shift-enter", "page"],
  ["left", "page"],
  ["right", "page"],
  ["backspace", "page"],
  ["secondary-z", "page"],
  ["secondary-shift-z", "page"],
  ["secondary-n", "web"],
  ["secondary-o", "web"],
  ["secondary-p", "web"],
  ["secondary-d", "web"],
  ["secondary-g", "web"],
  ["secondary-h", "web"],
  ["secondary-j", "web"],
  ["secondary-m", "web"],
  ["secondary-u", "web"],
  ["secondary-y", "web"],
  ["secondary-0", "web"],
  ["secondary-1", "web"],
  ["secondary-2", "web"],
  ["secondary-3", "web"],
  ["secondary-4", "web"],
  ["secondary-5", "web"],
  ["secondary-6", "web"],
  ["secondary-7", "web"],
  ["secondary-8", "web"],
  ["secondary-9", "web"],
  ["secondary-?", "web"],
  ["secondary-shift-a", "web"],
  ["secondary-shift-b", "web"],
  ["secondary-shift-c", "web"],
  ["secondary-shift-d", "web"],
  ["secondary-shift-g", "web"],
  ["secondary-shift-h", "web"],
  ["secondary-shift-i", "web"],
  ["secondary-shift-j", "web"],
  ["secondary-shift-m", "web"],
  ["secondary-shift-n", "web"],
  ["secondary-shift-o", "web"],
  ["secondary-shift-p", "web"],
  ["secondary-shift-q", "web"],
  ["secondary-shift-r", "web"],
  ["secondary-shift-t", "web"],
  ["secondary-shift-w", "web"],
]);
