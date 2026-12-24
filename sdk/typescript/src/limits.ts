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
  /** Styles of states (`hover_background` and the like) in the tree. */
  readonly maxStateStyles: number;
  /** Disclosures in the tree. */
  readonly maxDisclosures: number;
  /** Dialogs, popovers and menus the page has open at once. */
  readonly maxOpenOverlays: number;
  /** Keys the tree binds. */
  readonly maxShortcuts: number;
  /** Rows in one list at once, and in one viewport event. */
  readonly maxListRows: number;
  /** Rows a list says it has. */
  readonly maxTotalRows: number;
  /** Pixels a list says each of its rows is high. */
  readonly maxRowHeight: number;
  /** Pixels a list's rows come to, by what it says. */
  readonly maxListHeight: number;
  /** Lists inside one another. */
  readonly maxListDepth: number;
  /** Quotes, item lists, tables and figures inside one another. */
  readonly maxBlockDepth: number;
  /** Rows of a table, its header counted. */
  readonly maxTableRows: number;
  /** Cells of a table's row. */
  readonly maxTableColumns: number;
  /** Templates of the tree. */
  readonly maxTemplates: number;
  /** Bytes of the payload of the record that declares a template. */
  readonly maxTemplateBytes: number;
  /** Nodes of one template. */
  readonly maxTemplateNodes: number;
  /** Holes of one template, and values of one use. */
  readonly maxTemplateHoles: number;
  /** Bytes of one string or URL that fills a hole. */
  readonly maxHoleBytes: number;
  /** Bytes of all text and string values in the tree. */
  readonly maxTreeBytes: number;
  /** Records in one batch. */
  readonly maxOps: number;
  /** Bytes of one batch. */
  readonly maxBatchBytes: number;
  /** Bytes of the payload of one submit event. */
  readonly maxSubmitBytes: number;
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
  maxStateStyles: 8192,
  maxDisclosures: 1024,
  maxOpenOverlays: 8,
  maxShortcuts: 256,
  maxListRows: 1000,
  maxTotalRows: 1_000_000,
  maxRowHeight: 8192,
  maxListHeight: 8 << 20,
  maxListDepth: 2,
  maxBlockDepth: 32,
  maxTableRows: 4096,
  maxTableColumns: 128,
  maxTemplates: 64,
  maxTemplateBytes: 64 << 10,
  maxTemplateNodes: 64,
  maxTemplateHoles: 64,
  maxHoleBytes: 64 << 10,
  maxTreeBytes: 16 << 20,
  maxOps: 131_072,
  maxBatchBytes: 16 << 20,
  maxSubmitBytes: 1 << 20,
});

/** The bounds on a content page (`docs/VIEW.md`, section 19): the defaults, but for its nodes, and for templates, of which it has none. A reader lays out only what is near the window, so a long text costs it the text, not the layout. A frame of such a page may hold any number of trees, each bounded by itself: with templates a few bytes of it would stand for as much as a tree may hold. */
export const CONTENT_LIMITS: Limits = Object.freeze({ ...DEFAULT_LIMITS, maxNodes: 100_000, maxTemplates: 0 });

/** The bounds of the pages whose logic a site runs (`docs/PROTOCOL.md`, section 11). Times are in milliseconds. */
export interface PageLimits {
  /** Pages held at once. One more takes the place of the page that was idle for the longest; with none idle, it is refused (`503`). */
  readonly maxInstances: number;
  /** How long a page may be idle before it ends. */
  readonly idleExpiry: number;
  /** How often idle pages are looked over for that. A request that finds one past its time ends it too. */
  readonly sweepEvery: number;
  /** How long an answer stays open for a page that works. */
  readonly answerBound: number;
  /** How long a held request waits for the page to draw; its client then asks again. A client gives an answer up after 30 seconds: this and `answerBound` together stay under that. */
  readonly waitBound: number;
  /** How long a page that drew for a held request waits before it draws for one again: what changes meanwhile is drawn once. Events never wait for it. */
  readonly pushInterval: number;
  /** Outputs in one answer. */
  readonly maxAnswerOutputs: number;
  /** Bytes of the body of an events request. Under the default, a page ends when its user submits a form that the browser had no reason to refuse. */
  readonly maxBodyBytes: number;
  /** Events in one events request, and events of a page waiting for the handler that runs. Under the default, a page can end for what a browser may send. */
  readonly maxEvents: number;
  /** Requests of a page waiting for the browser's answer. */
  readonly maxRequests: number;
  /** Bytes a page may have waiting: events for the handler that runs, and requests for the browser. */
  readonly maxQueuedBytes: number;
}

/** The timers of a page that a browser runs at once, and the shortest time one waits, in milliseconds (`docs/GUEST.md`, section 4). */
export const TIMERS = Object.freeze({ max: 16, shortest: 100 });

/** The defaults. */
export const DEFAULT_PAGE_LIMITS: PageLimits = Object.freeze({
  maxInstances: 1024,
  idleExpiry: 10 * 60_000,
  sweepEvery: 30_000,
  answerBound: 3_000,
  waitBound: 20_000,
  pushInterval: 50,
  maxAnswerOutputs: 64,
  // The largest submit, and room for its record and the one it goes in.
  maxBodyBytes: DEFAULT_LIMITS.maxSubmitBytes + 64,
  // The fewest a server takes in one request.
  maxEvents: 2048,
  maxRequests: 64,
  maxQueuedBytes: 4 << 20,
});
