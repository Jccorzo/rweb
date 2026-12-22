// The view format's limits (`docs/VIEW.md`, section 4). Always on: a producer keeps every
// batch it writes within them, so a reader with the same limits never refuses one for size.

/** The bounds every batch and tree is kept within. */
export interface Limits {
  /** Levels of the tree (the root is 1, and a text node is a level). */
  readonly maxDepth: number;
  /** Nodes in the tree. */
  readonly maxNodes: number;
  /** Bytes of the text of one text node. */
  readonly maxTextBytes: number;
  /** Bytes of one string value. */
  readonly maxValueBytes: number;
  /** Bytes of the text of one text input. */
  readonly maxInputBytes: number;
  /** Options of one select or radio group. */
  readonly maxOptions: number;
  /** Controls with a name in one form. */
  readonly maxFormControls: number;
  /** Runs of text in one paragraph or heading. */
  readonly maxRuns: number;
  /** Bytes of one URL. */
  readonly maxUrlBytes: number;
  /** Pixels of an image's width, and of its height. */
  readonly maxImageSide: number;
  /** Images in the tree. */
  readonly maxImages: number;
  /** Bytes of all text and string values in the tree. */
  readonly maxTreeBytes: number;
  /** Records in one batch. */
  readonly maxOps: number;
  /** Bytes of one batch. */
  readonly maxBatchBytes: number;
}

/** The defaults, which every rweb reader uses. */
export const DEFAULT_LIMITS: Limits = Object.freeze({
  maxDepth: 128,
  maxNodes: 20_000,
  maxTextBytes: 1 << 20,
  maxValueBytes: 16 << 10,
  maxInputBytes: 64 << 10,
  maxOptions: 1024,
  maxFormControls: 1024,
  maxRuns: 1024,
  maxUrlBytes: 8 << 10,
  maxImageSide: 8192,
  maxImages: 256,
  maxTreeBytes: 16 << 20,
  maxOps: 131_072,
  maxBatchBytes: 16 << 20,
});
