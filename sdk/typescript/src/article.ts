// A page that is read (`docs/PROTOCOL.md`, section 4.12): its view is an `article`, which goes to
// a browser a screen at a time. The first part has the blocks that fit in the first flight, and
// each part after it more of them. Each block is an article of its own there, with its nodes
// numbered from the start, so that what is alike in two blocks is the same bytes. In HTML it is
// the same article, its first screen sent before the rest is written.

import { textOf } from "./articletext.js";
import type { Desc } from "./build.js";
import { ViewError } from "./errors.js";
import { CONTENT_LIMITS } from "./limits.js";
import { encodeOps, type Op } from "./ops.js";
import { Producer } from "./producer.js";
import type { StartContext } from "./live.js";
import { drawnElement, type Tree, type TreeNode } from "./tree.js";
import { PROPERTIES } from "./vocab.js";
import { ByteWriter } from "./wire.js";
import { zstdFrame, type ZstdMethod } from "./zstd.js";

/** The most bytes an answer's first part takes: what a connection sends before it waits for its client. */
export const FIRST_FLIGHT_BYTES = 14 * 1024;
/** The most bytes the first content frame's payload takes, as it is sent: the first flight, less room for the answer's headers and the frames before it. A single block that takes more goes alone. */
export const FIRST_PART_BYTES = FIRST_FLIGHT_BYTES - 1024;
/** About how many bytes the second content frame holds: it ends with the block that reaches them. Each one after it holds twice as many as the one before, up to `MAX_PART_BYTES`. */
export const PART_BYTES = 64 * 1024;
/** About how many bytes a content frame holds at most. */
export const MAX_PART_BYTES = 256 * 1024;

/** A page that is read: its route pattern and its article. It has no logic, no state here and no script in an ordinary browser. */
export interface ContentPage {
  readonly route: string;
  readonly start?: undefined;
  readonly render?: undefined;
  /** It asks for none: nothing of it runs. */
  readonly capabilities?: undefined;
  /**
   * The page's `article`, called once per request; it may wait for what it needs. A `LoadError`
   * or a `Refusal` it throws is the answer; anything else, and an article that a reader would
   * refuse, is a failure of the page, which is logged.
   */
  content(ctx: StartContext): Desc | Promise<Desc>;
}

/** `page` as a page that is read. */
export function contentPage(page: ContentPage): ContentPage {
  return page;
}

/** An article as the bytes of its content frames, which may be cut between any two of its blocks. */
export class Article {
  /** The tree a reader that has all of it holds. */
  readonly tree: Tree;
  private readonly ops: readonly Op[];
  private readonly bytes: Uint8Array;
  /** Where the article itself ends, and then where each block does. */
  private readonly ends: readonly number[];

  /** The article `desc` describes. One a reader would refuse, or whose root is another element, is a `ViewError`. */
  constructor(desc: Desc) {
    if (desc.element !== "article") throw new ViewError("misplaced", `the content of a page is an \`article\`, not a \`${String(desc.element)}\``, { where: "/" });
    const producer = new Producer(CONTENT_LIMITS);
    const { ops } = producer.render(desc);
    this.tree = producer.tree;
    this.ops = ops;
    // Nodes are written in document order, their ids with them: a block begins with its `create`.
    const root = this.tree.root;
    const starts: number[] = [];
    let created = 0;
    ops.forEach((op, i) => {
      if (op.op === "create") created = i;
      else if (op.op === "insert" && op.parent === root) starts.push(created);
    });
    const w = new ByteWriter();
    const batch = (ops: readonly Op[]) => {
      const bytes = encodeOps(ops);
      w.uleb(bytes.length).bytes(bytes);
      return w.length;
    };
    const alone = ops.filter((op) => (op.op === "create" || op.op === "root") && op.id === root);
    this.ends = [
      batch(ops.slice(0, starts[0])),
      ...starts.map((from, i) => batch([...alone, ...ops.slice(from, starts[i + 1]).map(numberedFrom((ops[from] as { id: number }).id, root))])),
    ];
    this.bytes = w.finish();
  }

  /** The whole article as one snapshot batch: what a reader draws that knows no content frames. */
  get snapshot(): Uint8Array {
    return encodeOps(this.ops);
  }

  /** The number of its blocks. */
  get blocks(): number {
    return this.ends.length - 1;
  }

  private end(blocks: number): number {
    return this.ends[Math.min(blocks, this.blocks)]!;
  }

  /** The first part: the article itself, then its first `blocks` blocks, or all there are. */
  first(blocks: number): Uint8Array {
    return this.bytes.subarray(0, this.end(blocks));
  }

  /** A part after the first: the blocks from `from` up to `to`. */
  more(from: number, to: number): Uint8Array {
    return this.bytes.subarray(this.end(from), this.end(to));
  }

  /** The block that ends the shortest stretch from block `from` that is at least `bytes` long, or the end. */
  reach(from: number, bytes: number): number {
    const until = this.end(from) + bytes;
    let [low, high] = [from, this.blocks];
    while (low < high) {
      const mid = (low + high) >> 1;
      if (this.end(mid) < until) low = mid + 1;
      else high = mid;
    }
    return low;
  }

  /** The article's title: its own, else the text of its first heading. */
  get title(): string | undefined {
    const root = this.tree.get(this.tree.root);
    const title = root?.props.get(PROPERTIES.title.tag);
    if (title?.type === "string") return title.value;
    const heading = this.find("heading", () => true);
    return heading === undefined ? undefined : textOf(this.tree, heading);
  }

  /** The text of its first paragraph that has any, at most 200 characters. */
  get description(): string | undefined {
    const text = (id: number) => textOf(this.tree, id).trim();
    const first = this.find("paragraph", (id) => text(id).length > 0);
    return first === undefined ? undefined : [...text(first)].slice(0, 200).join("");
  }

  /** The first block of `element` for which `is` holds. */
  private find(element: string, is: (id: number) => boolean): number | undefined {
    const blocks = this.tree.get(this.tree.root)?.children ?? [];
    return blocks.find((id) => drawnElement((this.tree.get(id) as TreeNode).kind) === element && is(id));
  }
}

/** `op`, of a block of the article `root` that begins with node `first`, as it is in an article that holds only that block: the article is node 1 and the block node 2. */
function numberedFrom(first: number, root: number): (op: Op) => Op {
  const id = (n: number) => (n === root ? 1 : n - first + 2);
  return (op) => {
    if (op.op === "insert") return { ...op, parent: id(op.parent), index: op.parent === root ? 0 : op.index, child: id(op.child) };
    return "id" in op ? { ...op, id: id(op.id) } : op;
  };
}

/** A content frame's batches, and its zstd frame when one was made to measure it. */
export interface ArticlePart {
  readonly batches: Uint8Array;
  readonly zstd?: Uint8Array | undefined;
  /** Whether it is the last. */
  readonly last: boolean;
}

/**
 * The parts `article` is sent in, each made when it is asked for. The first holds as many blocks
 * as fit in the first flight, at least one when there is one. How well a text compresses is only
 * known by doing it: it is done to a guess, and to a smaller one by what that came to.
 */
export function* articleParts(article: Article, zstd: "auto" | ZstdMethod): Generator<ArticlePart, void, void> {
  const all = article.blocks;
  let to = article.reach(0, 3 * FIRST_PART_BYTES);
  for (;;) {
    const batches = article.first(to);
    const made = zstdFrame(batches, zstd).bytes;
    if (made.length <= FIRST_PART_BYTES || to <= 1) {
      yield { batches, zstd: made, last: to === all };
      break;
    }
    const fits = Math.floor((batches.length * FIRST_PART_BYTES) / made.length);
    // Up to the block that would pass it, and always fewer than before.
    to = Math.min(Math.max(article.reach(0, fits) - 1, 1), to - 1);
  }
  for (let bytes = PART_BYTES; to < all; bytes = Math.min(2 * bytes, MAX_PART_BYTES)) {
    const from = to;
    to = Math.max(article.reach(from, bytes), from + 1);
    yield { batches: article.more(from, to), last: to === all };
  }
}
