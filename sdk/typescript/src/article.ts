// A page that is read (`docs/PROTOCOL.md`, section 4.12): its view is an `article`, which goes to
// a browser a screen at a time. The first part is a snapshot with the blocks that fit in the
// first flight; each part after it is a patch that appends blocks. In HTML it is the same
// article, its first screen sent before the rest is written.

import { textOf } from "./articletext.js";
import type { Desc } from "./build.js";
import { ViewError } from "./errors.js";
import { CONTENT_LIMITS } from "./limits.js";
import { encodeOps, opLength } from "./ops.js";
import { Producer } from "./producer.js";
import type { StartContext } from "./live.js";
import { drawnElement, type Tree, type TreeNode } from "./tree.js";
import { PROPERTIES } from "./vocab.js";
import { zstdFrame, type ZstdMethod } from "./zstd.js";

/** The most bytes an answer's first part takes: what a connection sends before it waits for its client. */
export const FIRST_FLIGHT_BYTES = 14 * 1024;
/** The most bytes the first content frame's payload takes, as it is sent: the first flight, less room for the answer's headers and the frames before it. A single block that takes more goes alone. */
export const FIRST_PART_BYTES = FIRST_FLIGHT_BYTES - 1024;
/** About how many bytes a content frame after the first holds: it ends with the block that reaches them. */
export const PART_BYTES = 64 * 1024;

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

/** An article as the bytes of its view tree, which may be cut between any two of its blocks. */
export class Article {
  /** The tree a reader that has all of it holds. */
  readonly tree: Tree;
  private readonly bytes: Uint8Array;
  /** Where the article itself ends, and then where each block does. */
  private readonly ends: readonly number[];

  /** The article `desc` describes. One a reader would refuse, or whose root is another element, is a `ViewError`. */
  constructor(desc: Desc) {
    if (desc.element !== "article") throw new ViewError("misplaced", `the content of a page is an \`article\`, not a \`${String(desc.element)}\``, { where: "/" });
    const producer = new Producer(CONTENT_LIMITS);
    const { ops } = producer.render(desc);
    this.tree = producer.tree;
    this.bytes = encodeOps(ops);
    // Nodes are written in document order: a block begins with its `create`, the last one before it is put in the article.
    const starts: number[] = [];
    let at = 0;
    let created = 0;
    for (const op of ops) {
      if (op.op === "create") created = at;
      else if (op.op === "insert" && op.parent === this.tree.root) starts.push(created);
      at += opLength(op);
    }
    this.ends = [...starts, at];
  }

  /** The number of its blocks. */
  get blocks(): number {
    return this.ends.length - 1;
  }

  private end(blocks: number): number {
    return this.ends[Math.min(blocks, this.blocks)]!;
  }

  /** The first part: the snapshot of the article with its first `blocks` blocks, or all there are. */
  first(blocks: number): Uint8Array {
    return this.bytes.subarray(0, this.end(blocks));
  }

  /** The patch that appends the blocks from `from` up to `to`. */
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

/** A content frame's batch, and its zstd frame when one was made to measure it. */
export interface ArticlePart {
  readonly batch: Uint8Array;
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
    const batch = article.first(to);
    const made = zstdFrame(batch, zstd).bytes;
    if (made.length <= FIRST_PART_BYTES || to <= 1) {
      yield { batch, zstd: made, last: to === all };
      break;
    }
    const fits = Math.floor((batch.length * FIRST_PART_BYTES) / made.length);
    // Up to the block that would pass it, and always fewer than before.
    to = Math.min(Math.max(article.reach(0, fits) - 1, 1), to - 1);
  }
  while (to < all) {
    const from = to;
    to = Math.max(article.reach(from, PART_BYTES), from + 1);
    yield { batch: article.more(from, to), last: to === all };
  }
}
