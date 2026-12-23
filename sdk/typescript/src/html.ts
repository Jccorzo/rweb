// A view tree as HTML (`docs/VIEW.md`, section 13), and a page's HTML and Markdown documents
// as the reference server writes them for a page whose content is a view tree
// (`docs/PROTOCOL.md`, section 3.2). The same tree gives the same bytes as the reference
// server: an ordinary browser gets the page's first frame as its `<main>`, written with the
// elements and attributes the wasm shell builds, and every value is escaped for its position.

import { SHELL_ENTRY, type ShellAssets } from "./shell.js";
import { MEDIA_WASM } from "./protocol.js";
import type { Tree, TreeNode } from "./tree.js";
import { drawnElement, elementOfTag, isStateStyle, propOfTag, propsInOrder } from "./tree.js";
import { ariaShortcut } from "./shortcut.js";
import { safeUrl } from "./url.js";
import { enumName, formatF32, type Value } from "./values.js";
import { PROPERTIES, STATES, STATE_STYLES, type PropName } from "./vocab.js";
import { utf8Length } from "./wire.js";

/** The tag of a box's element. */
export const TAG = "div";

/** The tag of a text input's element, and of the one a checkbox, a switch and a radio option start with. It has no content and no end tag. */
const INPUT = "input";
const TEXTAREA = "textarea";
/** The tag of an image's element. It has no content and no end tag. */
const IMAGE = "img";
/** The tag of a rule's element. It has no content and no end tag. */
const RULE = "hr";

/** The attribute holding an element's node id. */
export const NODE_ATTRIBUTE = "data-rweb-node";

/** `s` as the text content of an element: `&`, `<` and `>` as references, NUL as U+FFFD. */
export function escapeText(s: string): string {
  return s.replace(/[&<>\0]/g, (c) => (c === "&" ? "&amp;" : c === "<" ? "&lt;" : c === ">" ? "&gt;" : "\uFFFD"));
}

/** `s` as an attribute value between double quotes: besides the text escapes, both quotes and the backtick as references. */
export function escapeAttribute(s: string): string {
  return s.replace(/[&<>"'`\0]/g, (c) => {
    switch (c) {
      case "&":
        return "&amp;";
      case "<":
        return "&lt;";
      case ">":
        return "&gt;";
      case '"':
        return "&quot;";
      case "'":
        return "&#39;";
      case "`":
        return "&#96;";
      default:
        return "\uFFFD";
    }
  });
}

function prop(node: TreeNode, name: PropName): Value | undefined {
  return node.props.get(PROPERTIES[name].tag);
}

function flag(node: TreeNode, name: PropName): boolean {
  const v = prop(node, name);
  return v?.type === "bool" && v.value;
}

function word(node: TreeNode, name: PropName): string | undefined {
  const v = prop(node, name);
  return v?.type === "enum" ? enumName(v.enum, v.value) : undefined;
}

function str(node: TreeNode, name: PropName): string | undefined {
  const v = prop(node, name);
  return v?.type === "string" || v?.type === "url" ? v.value : undefined;
}

function count(node: TreeNode, name: PropName): number | undefined {
  const v = prop(node, name);
  return v?.type === "count" ? v.value : undefined;
}

function len(node: TreeNode, name: PropName): number | undefined {
  const v = prop(node, name);
  return v?.type === "length" ? v.value : undefined;
}

function hexColor(rgba: number): string {
  return (rgba & 0xff) === 0xff ? `#${(rgba >>> 8).toString(16).padStart(6, "0")}` : `#${rgba.toString(16).padStart(8, "0")}`;
}

/** The inline style of a box or a control: one declaration group per property, in tag order, in pixels. */
export function css(node: TreeNode): string {
  let out = "";
  const px = (name: string, v: number) => {
    out += `${name}:${formatF32(v)}px;`;
  };
  switch (word(node, "flow")) {
    case "row":
      out += "display:flex;flex-direction:row;";
      break;
    case "column":
      out += "display:flex;flex-direction:column;";
      break;
  }
  const sides = [len(node, "padding_top"), len(node, "padding_right"), len(node, "padding_bottom"), len(node, "padding_left")];
  if (sides.every((s) => s === sides[0])) {
    if (sides[0] !== undefined) px("padding", sides[0]);
  } else {
    ["top", "right", "bottom", "left"].forEach((side, i) => {
      const s = sides[i];
      if (s !== undefined) px(`padding-${side}`, s);
    });
  }
  const gap = len(node, "gap");
  if (gap !== undefined) px("gap", gap);
  if (flag(node, "grow")) out += "flex:1 1 0%;";
  if (flag(node, "full_width")) out += "width:100%;";
  if (flag(node, "full_height")) out += "height:100%;";
  if (word(node, "align") === "center") out += "align-items:center;";
  switch (word(node, "justify")) {
    case "between":
      out += "justify-content:space-between;";
      break;
    case "center":
      out += "justify-content:center;";
      break;
  }
  const size = len(node, "text_size");
  if (size !== undefined) px("font-size", size);
  if (flag(node, "bold")) out += "font-weight:700;";
  const border = len(node, "border_width");
  if (border !== undefined) {
    px("border-width", border);
    out += "border-style:solid;";
  }
  const radius = len(node, "corner_radius");
  if (radius !== undefined) px("border-radius", radius);
  if (word(node, "cursor") === "pointer") out += "cursor:pointer;";
  for (const [name, p] of [["background-color", "background"], ["color", "text_color"], ["border-color", "border_color"]] as const) {
    const c = prop(node, p);
    if (c?.type === "color") out += `${name}:${hexColor(c.rgba)};`;
  }
  return out + stateCss(node);
}

/** The custom property that holds the state style of property `name`. */
function stateVariable(name: PropName): string {
  return `--rweb-${name.replaceAll("_", "-")}`;
}

/** The styles a node declares for states, in tag order, as the custom properties that `stylesheet` reads. */
function stateCss(node: TreeNode): string {
  let out = "";
  for (const [tag, v] of propsInOrder(node.props)) {
    if (!isStateStyle(tag)) continue;
    const name = stateVariable(propOfTag(tag)!);
    if (v.type === "color") out += `${name}:${hexColor(v.rgba)};`;
    else if (v.type === "count") out += `${name}:${v.value}%;`;
  }
  return out;
}

/** When a state holds, as a selector. A control in a `label` is in a state when its `input` is. */
const STATE_SELECTORS: { readonly [S in (typeof STATES)[number]]: string } = {
  hover: ":hover:not(:disabled,:has(>input:disabled))",
  focus: ":is(:focus-visible,:has(>input:focus-visible))",
  pressed: ":active:not(:disabled,:has(>input:disabled))",
  disabled: ":is(:disabled,:has(>input:disabled))",
};
const STYLE_DECLARATIONS: { readonly [S in (typeof STATE_STYLES)[number]]: string } = {
  background: "background-color",
  text_color: "color",
  border_color: "border-color",
  opacity: "opacity",
};

/**
 * The style sheet of a page that holds a view tree (`docs/VIEW.md`, section 13): what a node
 * declares for a state shows on its element while the platform's pseudo-class for the state
 * holds. One text for every page.
 */
export function stylesheet(): string {
  let out = "";
  for (const state of STATES) {
    for (const style of STATE_STYLES) {
      const name = stateVariable(`${state}_${style}`);
      out += `:where([style*="${name}:"]${STATE_SELECTORS[state]}){${STYLE_DECLARATIONS[style]}:var(${name})!important}\n`;
    }
  }
  // What the shell hides: an element whose own style gives it a `display` would show in spite of `hidden`.
  out += `:where([${NODE_ATTRIBUTE}][hidden]){display:none!important}\n`;
  // What is shown over the page: a dialog is a box where it is until a script opens it, in the middle of the window; a popover or menu is where the script puts it.
  const over = "box-sizing:border-box;position:fixed;width:fit-content;height:fit-content;max-width:100%;max-height:100%;overflow:auto;background:Canvas;color:CanvasText;box-shadow:0 2px 12px rgba(0,0,0,.25)";
  out += `:where(dialog[${NODE_ATTRIBUTE}]){position:static;width:auto;height:auto;max-width:none;max-height:none;margin:0;border:0 solid;padding:0;background:none;color:inherit}\n`;
  out += `:where(dialog[${NODE_ATTRIBUTE}]:modal){${over};margin:auto!important}\n`;
  out += `:where(dialog[${NODE_ATTRIBUTE}])::backdrop{background:rgba(0,0,0,.3)}\n`;
  out += `:where([data-rweb-over]){${over};inset:0 auto auto 0;margin:0!important;border:0 solid;padding:0;z-index:1}\n`;
  // Tooltips for the keyboard, since a browser shows a `title` to the pointer alone: below the element, or after what it holds where what scrolls would cut it off.
  const tip = `[${NODE_ATTRIBUTE}][title]:is(:focus-visible,:has(>input:focus-visible))`;
  out += `:where(${tip}){position:relative}\n`;
  out += `:where(${tip})::after{content:attr(title);content:attr(title)/"";position:absolute;z-index:2;inset:100% auto auto 0;box-sizing:border-box;width:max-content;max-width:20rem;margin:4px 0;border-radius:4px;padding:4px 8px;background:CanvasText;color:Canvas;font:400 13px/1.4 system-ui,sans-serif;text-align:start;pointer-events:none}\n`;
  return `${out}:where(:is([data-rweb-over],dialog,.rweb-scroll) ${tip})::after{position:static;display:inline-block;margin:0 0 0 8px}\n`;
}

/** An attribute: its name and value, or `true` for a boolean attribute, written as its name alone. */
export type Attribute = readonly [string, string | true];

/** What a node is in HTML. */
export interface Shape {
  readonly tag: string;
  /** Its attributes, in order. Its node id is not among them. */
  readonly attributes: readonly Attribute[];
  /** The attributes of the `input` its element starts with, for a checkbox, a switch and a radio option. */
  readonly lead?: readonly Attribute[];
  /** The element between its element and what the node holds: a code block's `code`, a table's `tbody`. */
  readonly inner?: { readonly tag: string; readonly attributes: readonly Attribute[] };
  /** Whether its element holds its text (an input's is its `value`, an image's its `alt`, a box has none). */
  readonly text?: boolean;
}

/** What every control's element has, and a text's, a link box's and an image's: its class, style (after `base`, what makes the platform's element look as the view format says), author's id, role and label. */
function common(node: TreeNode, cls: string, role?: string, base = ""): Attribute[] {
  const out: Attribute[] = [["class", cls]];
  const style = base + css(node);
  if (style.length > 0) out.push(["style", style]);
  const key = str(node, "key");
  if (key !== undefined) out.push(["data-rweb-id", key]);
  const r = word(node, "role") ?? role;
  if (r !== undefined) out.push(["role", r]);
  const label = str(node, "label");
  if (label !== undefined) out.push(["aria-label", label]);
  return out;
}

/** `node` without the properties its element does not have, though it is given them. */
function without(node: TreeNode, names: readonly PropName[]): TreeNode {
  const props = new Map(node.props);
  for (const name of names) props.delete(PROPERTIES[name].tag);
  return { ...node, props };
}

/** What a list's own room would be made of: its rows' room is theirs. */
const ROOM: readonly PropName[] = ["padding_top", "padding_right", "padding_bottom", "padding_left", "gap"];

/**
 * A scroll container: it scrolls in its one direction, with what does not fit in the other cut
 * off. The children of a horizontal one are in a row, each as wide as it asks to be (columns of
 * a grid: they need no style of their own for it).
 */
function scroll(node: TreeNode): Shape {
  const across = word(node, "scroll_axis") === "horizontal";
  const high = len(node, "max_height");
  const base = across ? "overflow:auto hidden;display:grid;grid-auto-flow:column;grid-auto-columns:max-content;" : "overflow:hidden auto;";
  const max = high === undefined ? "" : `max-height:${formatF32(high)}px;`;
  return { tag: TAG, attributes: common(across ? without(node, ["flow", "justify"]) : node, "rweb-scroll", undefined, base + max) };
}

/** A row of a list: which of all its rows it is. */
function row(tree: Tree, node: TreeNode): Shape {
  const list = node.parent === 0 ? undefined : tree.get(node.parent);
  const total = list !== undefined && drawnElement(list.kind) === "list" ? count(list, "total_rows") : undefined;
  const index = count(node, "row_index");
  const place = total === undefined || index === undefined ? [] : [...given("aria-setsize", String(total)), ...given("aria-posinset", String(index + 1))];
  return { tag: TAG, attributes: [...common(node, "rweb-row", "listitem"), ...place] };
}

/** The attribute `name` with `value`, when there is one. */
function given(name: string, value: string | undefined): Attribute[] {
  return value === undefined ? [] : [[name, value]];
}

/** The key that activates `node`, for a page read aloud. */
function shortcut(node: TreeNode): Attribute[] {
  const chord = str(node, "shortcut");
  return given("aria-keyshortcuts", chord === undefined ? undefined : ariaShortcut(chord));
}

/** The tooltip of `node`, which takes a press: the browser shows it to the pointer, and the style sheet to the keyboard. */
function title(node: TreeNode): Attribute[] {
  return given("title", str(node, "tooltip") || undefined);
}

/** The boolean attribute `name`, when `on`. */
function when(name: string, on: boolean): Attribute[] {
  return on ? [[name, true]] : [];
}

/** A text input's placeholder and the bounds on what the user types. */
function bounds(node: TreeNode): Attribute[] {
  return [
    ...given("placeholder", str(node, "placeholder")),
    ...given("maxlength", count(node, "max_length")?.toString()),
    ...when("required", flag(node, "required")),
    ...when("readonly", flag(node, "read_only")),
    ...when("disabled", flag(node, "disabled")),
  ];
}

/** An option: an `option` of a select, else a radio button in its label. */
function option(tree: Tree, node: TreeNode): Shape {
  const parent = node.parent === 0 ? undefined : tree.get(node.parent);
  const kind = parent === undefined ? undefined : elementOfTag(parent.kind.element);
  const list = kind === "select" || kind === "radio_group" ? parent : undefined;
  const value = str(node, "value") ?? "";
  const chosen = list !== undefined && str(list, "value") === value;
  const disabled = when("disabled", flag(node, "disabled") || (list !== undefined && flag(list, "disabled")));
  if (kind === "select") {
    return { tag: "option", attributes: [...common(node, "rweb-option"), ["value", value], ...disabled, ...when("selected", chosen)], text: true };
  }
  const lead: Attribute[] = [["type", "radio"], ["name", `rweb-${node.parent}`], ["value", value], ...disabled, ...when("checked", chosen)];
  return { tag: "label", attributes: common(node, "rweb-option"), lead, text: true };
}

/** An inline run's attributes: what its text is besides what its element says, and its author's id. `struck` is how its element's text is decorated once it is struck through too. */
function runAttributes(node: TreeNode, struck: string): Attribute[] {
  let style = "";
  if (flag(node, "bold")) style += "font-weight:700;";
  if (flag(node, "italic")) style += "font-style:italic;";
  if (flag(node, "monospace")) style += "font-family:monospace;";
  if (flag(node, "strikethrough")) style += `text-decoration:${struck};`;
  return [...given("style", style === "" ? undefined : style), ...given("data-rweb-id", str(node, "key"))];
}

/** What makes the platform's paragraph or heading look as the view format says. */
function written(node: TreeNode): string {
  return flag(node, "as_written") ? "margin:0;white-space:pre-wrap;" : "margin:0;";
}

/** The parent of `node` in `tree`, if it has one. */
function parentOf(tree: Tree, node: TreeNode): TreeNode | undefined {
  return node.parent === 0 ? undefined : tree.get(node.parent);
}

/** A cell of a table's row: one of the header's says what is in the column below it. */
function cell(tree: Tree, node: TreeNode): Shape {
  const row = parentOf(tree, node);
  const heads = row !== undefined && flag(row, "header_row");
  const align = word(node, "text_align");
  const base = `padding:4px 8px;${align === undefined ? "" : `text-align:${align};`}`;
  return { tag: heads ? "th" : "td", attributes: [...common(node, "rweb-cell", undefined, base), ...given("scope", heads ? "col" : undefined)] };
}

/** What the compiler says of an element of the vocabulary that `shape` has no case for: nothing is of this type, so its message names the element and what to do. */
type NoHtml<E extends string> = [E] extends [never] ? never : `the element \`${E}\` has no HTML: write its case in shape(), in src/html.ts, as docs/VIEW.md, section 13, gives it`;

/** What node `id` of `tree` is in HTML (`undefined` for a node that is text, or not in the tree). */
export function shape(tree: Tree, id: number): Shape | undefined {
  const node = tree.get(id);
  if (node === undefined) return undefined;
  const drawn = drawnElement(node.kind);
  switch (drawn) {
    case "text":
      return undefined;
    case undefined:
      return {
        tag: TAG,
        attributes: [
          ["class", "rweb-unknown"],
          ["style", "display:contents;"],
        ],
      };
    case "box": {
      const clickable = flag(node, "clickable");
      const role = word(node, "role") ?? (clickable ? "button" : undefined);
      const out: Attribute[] = [["class", role === "alert" ? "rweb-error" : "rweb-box"]];
      const style = css(node);
      if (style.length > 0) out.push(["style", style]);
      const key = str(node, "key");
      if (key !== undefined) out.push(["data-rweb-id", key]);
      if (role !== undefined) out.push(["role", role]);
      if (clickable) out.push(["tabindex", "0"]);
      const label = str(node, "label");
      if (label !== undefined) out.push(["aria-label", label]);
      if (clickable) out.push(...shortcut(node), ...title(node));
      return { tag: TAG, attributes: out };
    }
    case "form":
      return { tag: "form", attributes: [...common(node, "rweb-form", "form"), ["method", "dialog"]] };
    case "button": {
      const pending = flag(node, "pending");
      const type: Attribute = ["type", flag(node, "submits") ? "submit" : "button"];
      const busy = pending ? "true" : undefined;
      return { tag: "button", attributes: [...common(node, "rweb-button"), ...shortcut(node), ...title(node), type, ...when("disabled", flag(node, "disabled") || pending), ...given("aria-busy", busy)] };
    }
    case "disclosure":
      // Whether what it toggles is shown is the user's: no HTML says it, and without a script everything is shown.
      return { tag: "button", attributes: [...common(node, "rweb-disclosure"), ...shortcut(node), ...title(node), ["type", "button"], ...when("disabled", flag(node, "disabled"))] };
    case "text_input":
      return {
        tag: INPUT,
        attributes: [...common(node, "rweb-input"), ["type", "text"], ...given("name", str(node, "name")), ["value", node.text ?? ""], ...bounds(node)],
      };
    case "text_area":
      return { tag: TEXTAREA, attributes: [...common(node, "rweb-textarea"), ...given("name", str(node, "name")), ...bounds(node)], text: true };
    case "checkbox":
    case "switch": {
      const lead: Attribute[] = [
        ["type", "checkbox"],
        ...given("role", drawn === "switch" ? "switch" : undefined),
        ...given("name", str(node, "name")),
        ...when("required", flag(node, "required")),
        ...when("disabled", flag(node, "disabled")),
        ...when("checked", flag(node, "checked")),
        ...shortcut(node),
        // What is read aloud is the lead, and the pointer may rest on the rest of the label.
        ...title(node),
      ];
      return { tag: "label", attributes: [...common(node, drawn === "switch" ? "rweb-switch" : "rweb-check"), ...title(node)], lead };
    }
    case "radio_group":
      return { tag: TAG, attributes: common(node, "rweb-radios", "radiogroup") };
    case "select":
      return {
        tag: "select",
        attributes: [...common(node, "rweb-select"), ...given("name", str(node, "name")), ...when("required", flag(node, "required")), ...when("disabled", flag(node, "disabled"))],
      };
    case "option":
      return option(tree, node);
    case "paragraph": {
      // A figure's paragraphs are what it says of itself.
      const parent = parentOf(tree, node);
      const caption = parent !== undefined && drawnElement(parent.kind) === "figure";
      return { tag: caption ? "figcaption" : "p", attributes: common(node, "rweb-text", undefined, written(node)) };
    }
    case "heading":
      return { tag: `h${count(node, "heading_level") ?? 1}`, attributes: common(node, "rweb-heading", undefined, written(node)) };
    case "strong":
    case "emphasis":
    case "code":
    case "struck":
      return { tag: drawn === "emphasis" ? "em" : drawn === "struck" ? "s" : drawn, attributes: runAttributes(node, "line-through"), text: true };
    case "link":
      return {
        tag: "a",
        attributes: [["class", "rweb-link"], ...runAttributes(node, "underline line-through"), ...given("aria-label", str(node, "label")), ...shortcut(node), ...given("href", str(node, "href"))],
        text: true,
      };
    case "link_box":
      return { tag: "a", attributes: [...common(node, "rweb-link-box", undefined, "display:block;color:inherit;text-decoration:none;"), ...shortcut(node), ...title(node), ...given("href", str(node, "href"))] };
    case "image":
      return {
        tag: IMAGE,
        attributes: [
          ...common(node, "rweb-image", undefined, "display:block;max-width:100%;object-fit:contain;"),
          ...given("src", str(node, "src")),
          ["alt", node.text ?? ""],
          ...given("width", count(node, "image_width")?.toString()),
          ...given("height", count(node, "image_height")?.toString()),
        ],
      };
    case "article":
      return { tag: "article", attributes: common(node, "rweb-article", undefined, "display:flex;flex-direction:column;gap:12px;") };
    case "item_list": {
      const start = count(node, "list_start");
      return { tag: start === undefined ? "ul" : "ol", attributes: [...common(node, "rweb-items", undefined, "margin:0;"), ...given("start", start === 1 ? undefined : start?.toString())] };
    }
    case "item":
      return { tag: "li", attributes: common(node, "rweb-item") };
    case "quote":
      return { tag: "blockquote", attributes: common(node, "rweb-quote", undefined, "margin:0;padding-left:16px;border-left:3px solid;display:flex;flex-direction:column;gap:12px;") };
    case "code_block": {
      const language = str(node, "language");
      return {
        tag: "pre",
        attributes: common(node, "rweb-code", undefined, "margin:0;overflow:auto;"),
        inner: { tag: "code", attributes: given("class", language === undefined ? undefined : `language-${language}`) },
        text: true,
      };
    }
    case "table":
      return { tag: "table", attributes: common(node, "rweb-table", undefined, "border-collapse:collapse;"), inner: { tag: "tbody", attributes: [] } };
    case "table_row":
      return { tag: "tr", attributes: common(node, "rweb-table-row") };
    case "table_cell":
      return cell(tree, node);
    case "rule":
      return { tag: RULE, attributes: common(node, "rweb-rule", undefined, "margin:0;") };
    case "figure":
      return { tag: "figure", attributes: common(node, "rweb-figure", undefined, "margin:0;") };
    case "picture":
      return {
        tag: IMAGE,
        attributes: [...common(node, "rweb-picture", undefined, "display:block;max-width:100%;"), ...given("src", str(node, "src")), ["alt", node.text ?? ""]],
      };
    case "scroll":
      return scroll(node);
    case "list":
      // Its rows are where it puts them, one below the other.
      return { tag: TAG, attributes: common(without(node, [...ROOM, "flow", "align", "justify"]), "rweb-list", "list", "display:flex;flex-direction:column;") };
    case "row":
      return row(tree, node);
    // What is open is the user's: no HTML says it, and without a script each is where it is in the page.
    case "dialog":
      return { tag: "dialog", attributes: [...common(node, "rweb-dialog"), ["open", true]] };
    case "popover":
      return { tag: TAG, attributes: common(node, "rweb-popover") };
    case "menu":
      return { tag: TAG, attributes: common(node, "rweb-menu") };
    case "list_rest":
      return { tag: TAG, attributes: common(node, "rweb-rest", "listitem") };
    default: {
      const missing: NoHtml<typeof drawn> = drawn;
      throw new Error(`no HTML for element ${String(missing)}`);
    }
  }
}

function startTag(tag: string, attributes: readonly Attribute[]): string {
  return `<${tag}${attributes.map(([name, value]) => (value === true ? ` ${name}` : ` ${name}="${escapeAttribute(value)}"`)).join("")}>`;
}

/** The HTML of `tree`: its root's element (or text) and everything under it. Empty for an empty tree. */
export function treeHtml(tree: Tree): string {
  return [...treeHtmlParts(tree)].join("");
}

/** The HTML of `tree` in parts, each written when it is asked for: a part ends where one of the root's children does. Written without recursion. */
export function* treeHtmlParts(tree: Tree): Generator<string, void, void> {
  let out = "";
  const open: [number, string][] = [];
  for (const [id, node, depth] of tree.walk()) {
    if (depth === 2 && open.length > 1) {
      while (open[open.length - 1]![0] >= depth) out += `</${open.pop()![1]}>`;
      yield out;
      out = "";
    }
    while (open.length > 0 && open[open.length - 1]![0] >= depth) out += `</${open.pop()![1]}>`;
    const s = shape(tree, id);
    if (s === undefined) {
      out += escapeText(node.text ?? "");
      continue;
    }
    out += startTag(s.tag, [[NODE_ATTRIBUTE, String(id)], ...s.attributes]);
    if (s.lead !== undefined) out += startTag(INPUT, s.lead);
    if (s.tag === INPUT || s.tag === IMAGE || s.tag === RULE) continue;
    open.push([depth, s.tag]);
    if (s.inner !== undefined) {
      out += startTag(s.inner.tag, s.inner.attributes);
      open.push([depth, s.inner.tag]);
    }
    if (s.text === true) {
      const text = node.text ?? "";
      // An HTML parser drops a line break right after `<textarea>`.
      out += (s.tag === TEXTAREA && text.startsWith("\n") ? "\n" : "") + escapeText(text);
    }
  }
  while (open.length > 0) out += `</${open.pop()![1]}>`;
  yield out;
}

// ---- pages --------------------------------------------------------------------------------

/** The wasm shell a page loads, which has this server drive it, and what it starts from. */
export interface ShellPage {
  readonly assets: ShellAssets;
  /** The page's route pattern. */
  readonly route: string;
  /** Its capability mask. */
  readonly capabilities: number;
  /** The bytes of its first frame's snapshot, when it has one. */
  readonly frame?: Uint8Array | undefined;
}

/** What a page's HTML head and body are written from. */
export interface HtmlPage {
  /** The request's path, as it came. */
  readonly path: string;
  /** The site's public origin (`https://example.com`), for `og:url` and the canonical link; none without it. */
  readonly origin?: string | undefined;
  /** The shell it loads; without it the page has no script. */
  readonly shell?: ShellPage | undefined;
}

/** A document of headings and paragraphs: what an error page holds. */
export interface SimpleDocument {
  readonly title?: string | undefined;
  readonly blocks: readonly ({ readonly heading: string } | { readonly paragraph: string })[];
}

function head(title: string, description: string | undefined, page: HtmlPage, styles = ""): string {
  let out =
    '<!DOCTYPE html>\n<html lang="en">\n<head>\n<meta charset="utf-8">\n<meta name="viewport" content="width=device-width, initial-scale=1">\n';
  out += `<title>${escapeText(title)}</title>\n`;
  out += '<meta property="og:type" content="website">\n';
  out += `<meta property="og:title" content="${escapeAttribute(title)}">\n`;
  if (description !== undefined) {
    const d = escapeAttribute(description);
    out += `<meta name="description" content="${d}">\n<meta property="og:description" content="${d}">\n`;
  }
  const url = page.origin === undefined ? undefined : safeUrl(`${page.origin}${page.path}`);
  if (url !== undefined) {
    const u = escapeAttribute(url);
    out += `<meta property="og:url" content="${u}">\n<link rel="canonical" href="${u}">\n`;
  }
  const path = safeUrl(page.path);
  if (path !== undefined) out += `<link rel="alternate" type="text/markdown" href="${escapeAttribute(path)}">\n`;
  out += styles;
  return page.shell === undefined ? out : out + shellTags(page.shell.assets);
}

/** What loads the shell: everything its entry loads as preloads, so that none of it waits for a script to run, then the entry. */
function shellTags(assets: ShellAssets): string {
  let out = "";
  for (const { name, contentType } of assets.files) {
    const path = escapeAttribute(assets.path(name));
    if (name === SHELL_ENTRY) continue;
    out += contentType === MEDIA_WASM ? `<link rel="preload" href="${path}" as="fetch" type="application/wasm" crossorigin>\n` : `<link rel="modulepreload" href="${path}">\n`;
  }
  return `${out}<script type="module" src="${escapeAttribute(assets.path(SHELL_ENTRY))}"></script>\n`;
}

/** `s` as a JSON string that can stand in a script element. */
function jsonString(s: string): string {
  return JSON.stringify(s).replace(/[<>&\u2028\u2029]/g, (c) => `\\u${c.charCodeAt(0).toString(16).padStart(4, "0")}`);
}

/** The boot data: what the shell takes the page over from. It names no instance of the page. */
function bootData({ route, capabilities, frame }: ShellPage): string {
  const first = frame === undefined ? "" : `,"frame":"${Buffer.from(frame).toString("base64url")}"`;
  return `<script type="application/json" id="rweb-boot">{"route":${jsonString(route)},"capabilities":${capabilities}${first},"runs":"server"}</script>\n`;
}

const TAIL = "</body>\n</html>\n";

/**
 * The HTML document of a page whose content is the view tree `frame`: its `<main>` holds the
 * tree. Such a page has no document of its own, so its title is the request's path. With
 * `frame` undefined (its render failed) `<main>` holds an empty article, as the reference
 * server writes it.
 */
export function pageHtml(frame: Tree | undefined, page: HtmlPage): string {
  // A page without a first frame gets one from its shell, whose elements need the rules too.
  const drawn = frame !== undefined || page.shell !== undefined;
  const styles = drawn ? `<style>\n${stylesheet()}</style>\n` : "";
  const top = head(page.path, undefined, page, styles);
  const end = page.shell === undefined ? TAIL : bootData(page.shell) + TAIL;
  if (frame === undefined) return `${top}</head>\n<body>\n<main>\n<article>\n</article>\n</main>\n${end}`;
  return `${top}</head>\n<body>\n<main>\n${treeHtml(frame)}\n</main>\n${end}`;
}

/**
 * The HTML document of a page that is read, in parts: the first is about `first` bytes, enough
 * to show, and each after it about `rest`. They end between two blocks of the article. It loads
 * no shell: nothing of such a page runs.
 */
export function* articleHtml(article: { readonly tree: Tree; readonly title: string | undefined; readonly description: string | undefined }, page: Omit<HtmlPage, "shell">, first: number, rest: number): Generator<{ readonly html: string; readonly last: boolean }, void, void> {
  const { tree } = article;
  // Without a style for a state nothing reads the rules for them.
  const styled = [...tree.walk()].some(([, node]) => [...node.props.keys()].some(isStateStyle));
  let out = `${head(article.title ?? page.path, article.description, page, styled ? `<style>\n${stylesheet()}</style>\n` : "")}</head>\n<body>\n<main>\n`;
  let left = first - utf8Length(out);
  for (const block of treeHtmlParts(tree)) {
    if (left <= 0) {
      yield { html: out, last: false };
      out = "";
      left = rest;
    }
    out += block;
    left -= utf8Length(block);
  }
  yield { html: `${out}\n</main>\n${TAIL}`, last: true };
}

/** `s` without Unicode white space at either end. */
function trimWhiteSpace(s: string): string {
  return s.replace(/^\p{White_Space}+|\p{White_Space}+$/gu, "");
}

/** The HTML document of `doc` (an error page). */
export function documentHtml(doc: SimpleDocument, page: HtmlPage): string {
  const firstHeading = doc.blocks.find((b) => "heading" in b);
  const title = doc.title ?? (firstHeading !== undefined && "heading" in firstHeading ? firstHeading.heading : page.path);
  // The text of the first paragraph that has any, trimmed, at most 200 characters.
  const texts = doc.blocks.flatMap((b) => ("paragraph" in b ? [trimWhiteSpace(b.paragraph)] : []));
  const first = texts.find((t) => t.length > 0);
  const description = first === undefined ? undefined : [...first].slice(0, 200).join("");
  let out = head(title, description, page) + "</head>\n<body>\n<main>\n<article>\n";
  for (const b of doc.blocks) {
    out += "heading" in b ? `<h1>${escapeText(b.heading)}</h1>\n` : `<p>${escapeText(b.paragraph)}</p>\n`;
  }
  return `${out}</article>\n</main>\n${TAIL}`;
}

const MARKDOWN_SPECIAL = "\\`*_[]<>|~&";
const MARKDOWN_LINE_START = "#-+=";

/** Plain text in Markdown: special characters escaped, line breaks as spaces; when it starts a line, what would start a heading or a list escaped too. */
export function markdownInline(s: string, lineStart: boolean): string {
  const chars = [...s];
  let digits = 0;
  while (digits < chars.length && /^[0-9]$/.test(chars[digits]!)) digits += 1;
  let out = "";
  chars.forEach((c, i) => {
    if (c === "\n" || c === "\r" || c === "\u2028" || c === "\u2029") out += " ";
    else if (c === "\0") out += "\uFFFD";
    else if (MARKDOWN_SPECIAL.includes(c) || (lineStart && i === 0 && MARKDOWN_LINE_START.includes(c))) out += `\\${c}`;
    else if ((c === "." || c === ")") && lineStart && digits > 0 && i === digits && (i + 1 >= chars.length || /^\p{White_Space}$/u.test(chars[i + 1]!))) {
      out += `\\${c}`;
    } else out += c;
  });
  return out;
}

/** The Markdown of `doc`: its title as a heading unless it has one, then its blocks, one blank line between them. */
export function documentMarkdown(doc: SimpleDocument): string {
  const blocks: string[] = [];
  if (doc.title !== undefined && !doc.blocks.some((b) => "heading" in b)) blocks.push(`# ${markdownInline(doc.title, false)}`);
  for (const b of doc.blocks) {
    blocks.push("heading" in b ? `# ${markdownInline(b.heading, false)}` : markdownInline(b.paragraph, true));
  }
  return `${blocks.filter((b) => b.length > 0).join("\n\n")}\n`;
}
