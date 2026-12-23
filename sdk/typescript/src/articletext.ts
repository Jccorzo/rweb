// The text of an article (`docs/VIEW.md`, sections 15 and 18) where no browser lays it out: its
// paragraphs' words as a reader shows them, and the article as Markdown, by the rules the
// reference server writes a document with.

import { markdownInline } from "./html.js";
import { drawnElement, type Tree, type TreeNode } from "./tree.js";
import { safeUrl } from "./url.js";
import { enumName } from "./values.js";
import { PROPERTIES, type PropName } from "./vocab.js";

function flag(node: TreeNode, name: PropName): boolean {
  const v = node.props.get(PROPERTIES[name].tag);
  return v?.type === "bool" && v.value;
}

function string(node: TreeNode, name: PropName): string | undefined {
  const v = node.props.get(PROPERTIES[name].tag);
  return v?.type === "string" || v?.type === "url" ? v.value : undefined;
}

function count(node: TreeNode, name: PropName): number | undefined {
  const v = node.props.get(PROPERTIES[name].tag);
  return v?.type === "count" ? v.value : undefined;
}

function childrenOf(tree: Tree, node: TreeNode): TreeNode[] {
  return (node.children ?? []).map((id) => tree.get(id)!);
}

/** Each run of paragraph or heading `node` with its text. White space is collapsed over the whole text, as HTML collapses it: any stretch of it is one space, and none is at the beginning; in one that is `as_written` it is all kept. */
function runs(tree: Tree, node: TreeNode): [TreeNode, string][] {
  let afterSpace = true;
  return childrenOf(tree, node).map((run) => {
    let text = run.text ?? "";
    if (!flag(node, "as_written")) {
      text = text.replace(/[ \t\n\r\f]+/g, " ");
      if (afterSpace && text.startsWith(" ")) text = text.slice(1);
      if (text.length > 0) afterSpace = text.endsWith(" ");
    }
    return [run, text];
  });
}

/** The words of paragraph or heading `id`, a space for each line break. */
export function textOf(tree: Tree, id: number): string {
  const node = tree.get(id);
  if (node === undefined) return "";
  return runs(tree, node).map(([, text]) => text.replaceAll("\n", " ")).join("");
}

// ---- Markdown -----------------------------------------------------------------------------

/** A line break in a line of Markdown. */
const BREAK = "\\\n";

function longestRun(s: string): number {
  return Math.max(0, ...[...s.matchAll(/`+/g)].map((m) => m[0].length));
}

/** Inline code: between one more backtick than the longest run inside, with spaces inside when it begins or ends with one. */
function codeSpan(s: string): string {
  const line = s.replace(/[\n\r]/g, " ");
  const fence = "`".repeat(longestRun(line) + 1);
  const pad = line.length === 0 || line.startsWith("`") || line.endsWith("`") ? " " : "";
  return `${fence}${pad}${line}${pad}${fence}`;
}

function codeBlock(node: TreeNode): string {
  const code = node.text ?? "";
  const fence = "`".repeat(Math.max(longestRun(code) + 1, 3));
  const info = (string(node, "language") ?? "").replace(/[^A-Za-z0-9+\-_.#]/g, "");
  return `${fence}${info}\n${code}${code.endsWith("\n") ? "" : "\n"}${fence}`;
}

/** A link's or an image's target, in angle brackets: a URL holds nothing that ends it early. */
function target(node: TreeNode, name: "href" | "src"): string | undefined {
  const url = string(node, name);
  const safe = url === undefined ? undefined : safeUrl(url);
  return safe === undefined ? undefined : `<${safe}>`;
}

/** The runs of `node` as Markdown; `lineStart` when they begin a line. Runs next to each other that lead to one place are one link. */
function inline(tree: Tree, node: TreeNode, lineStart: boolean): string {
  let out = "";
  let starts = lineStart;
  let link: string | undefined;
  const close = () => {
    if (link !== undefined) out += `](${link})`;
    link = undefined;
  };
  for (const [run, text] of runs(tree, node)) {
    if (text.length === 0) continue;
    const element = drawnElement(run.kind);
    const to = element === "link" ? target(run, "href") : undefined;
    if (to !== link) {
      close();
      if (to !== undefined) {
        out += "[";
        starts = false;
      }
      link = to;
    }
    const styled = element !== "text";
    const is = (name: string, prop: PropName) => element === name || (styled && flag(run, prop));
    const around = (is("struck", "strikethrough") ? "~~" : "") + (is("strong", "bold") ? "**" : "") + (is("emphasis", "italic") ? "*" : "");
    let words: string;
    if (is("code", "monospace")) words = codeSpan(text);
    else {
      const begins = starts && around === "";
      words = text
        .split("\n")
        .map((line, i) => markdownInline(line, i > 0 || begins))
        .join(BREAK);
    }
    out += around + words + [...around].reverse().join("");
    starts = false;
  }
  close();
  return out;
}

/** `text` with `first` before its first line and `rest` before the others. */
function indent(text: string, first: string, rest: string): string {
  return text
    .split("\n")
    .map((line, i) => (line === "" ? rest.trimEnd() : (i === 0 ? first : rest) + line))
    .join("\n");
}

function image(node: TreeNode): string {
  const src = target(node, "src");
  const alt = node.text ?? "";
  return src === undefined ? markdownInline(alt, true) : `![${markdownInline(alt, false)}](${src})`;
}

/** A cell is one line: its blocks one after another, and a space for each break. */
function tableCell(tree: Tree, node: TreeNode): string {
  const lines: string[] = [];
  const stack = childrenOf(tree, node).reverse();
  while (stack.length > 0) {
    const n = stack.pop()!;
    const element = drawnElement(n.kind);
    if (element === "paragraph" || element === "heading") lines.push(inline(tree, n, false));
    else if (element === "code_block") lines.push(codeSpan(n.text ?? ""));
    else if (n.text !== undefined) lines.push(markdownInline(n.text, false));
    else stack.push(...childrenOf(tree, n).reverse());
  }
  return lines.join(BREAK).replaceAll(BREAK, " ");
}

function table(tree: Tree, node: TreeNode): string {
  const rows = childrenOf(tree, node).map((row) => ({ header: flag(row, "header_row"), cells: childrenOf(tree, row) }));
  const columns = Math.max(0, ...rows.map((r) => r.cells.length));
  if (columns === 0) return "";
  const line = (cells: readonly string[]) => `|${Array.from({ length: columns }, (_, i) => ` ${cells[i] ?? ""} |`).join("")}`;
  const align = Array.from({ length: columns }, (_, i) => {
    for (const { cells } of rows) {
      const v = cells[i]?.props.get(PROPERTIES.text_align.tag);
      if (v?.type === "enum") return { left: ":---", center: ":---:", right: "---:" }[enumName(v.enum, v.value) ?? ""] ?? "---";
    }
    return "---";
  });
  const lines = rows.map((r) => line(r.cells.map((c) => tableCell(tree, c))));
  // Markdown has no table without a header: its cells are empty then.
  const head = rows[0]?.header === true ? lines.shift()! : line([]);
  return [head, line(align), ...lines].join("\n");
}

function list(tree: Tree, node: TreeNode): string {
  const start = count(node, "list_start");
  const items = childrenOf(tree, node).map((item, i) => {
    const marker = start === undefined ? "- " : `${start + i}. `;
    const body = blocks(tree, item).join("\n\n");
    return body === "" ? marker.trimEnd() : indent(body, marker, " ".repeat(marker.length));
  });
  return items.join("\n");
}

function figure(tree: Tree, node: TreeNode): string[] {
  const [first, second, ...others] = childrenOf(tree, node);
  const drawn = (n: TreeNode | undefined) => (n === undefined ? undefined : drawnElement(n.kind));
  if (others.length > 0 || !(drawn(first) === "picture" || drawn(first) === "image") || drawn(second) !== "paragraph") return blocks(tree, node);
  const caption = runs(tree, second!).map(([, text]) => text).join("");
  return [`${image(first!)}${BREAK}*${markdownInline(caption, false)}*`];
}

/** What is in `node`, block by block, without those that say nothing. A box, and an element that is not known, is what is in it. The tree is bounded in depth, and so is this. */
function blocks(tree: Tree, node: TreeNode): string[] {
  const out: string[] = [];
  for (const n of childrenOf(tree, node)) {
    switch (drawnElement(n.kind)) {
      case "heading":
        out.push(`${"#".repeat(count(n, "heading_level") ?? 1)} ${inline(tree, n, false).replaceAll(BREAK, " ")}`);
        break;
      case "paragraph":
        out.push(inline(tree, n, true));
        break;
      case "code_block":
        out.push(codeBlock(n));
        break;
      case "table":
        out.push(table(tree, n));
        break;
      case "item_list":
        out.push(list(tree, n));
        break;
      case "quote":
        out.push(indent(blocks(tree, n).join("\n\n"), "> ", "> "));
        break;
      case "picture":
      case "image":
        out.push(image(n));
        break;
      case "figure":
        out.push(...figure(tree, n));
        break;
      case "rule":
        out.push("---");
        break;
      default:
        if (n.text !== undefined) out.push(markdownInline(n.text, true));
        else out.push(...blocks(tree, n));
    }
  }
  return out.filter((b) => b !== "");
}

/** The Markdown of the article in `tree`: its title as a heading unless it has one of level 1, then its blocks, one blank line between them. */
export function articleMarkdown(tree: Tree): string {
  const root = tree.get(tree.root);
  if (root === undefined) return "\n";
  const title = string(root, "title");
  const headed = childrenOf(tree, root).some((n) => drawnElement(n.kind) === "heading" && (count(n, "heading_level") ?? 1) === 1);
  const all = blocks(tree, root);
  if (title !== undefined && !headed) all.unshift(`# ${markdownInline(title, false)}`);
  return `${all.join("\n\n")}\n`;
}
