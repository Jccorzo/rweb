// A page whose logic runs here: plain functions over a state. `start` makes the state, `render`
// draws it, and a handler takes it and an event and gives the next one. `PageRun` is one such
// page while someone has it open: it matches what comes up from the browser to the page's view,
// runs its handlers one at a time, and gives what the page draws and asks for as the outputs of
// the guest contract (`docs/GUEST.md`). It knows nothing of HTTP, tokens or time
// (`instances.ts`).

import type { Desc } from "./build.js";
import { Refusal, RequestError, SiteError } from "./errors.js";
import type { ControlState, SubmitField, ViewEvent } from "./events.js";
import { Inbox, type Queued } from "./inbox.js";
import { DEFAULT_LIMITS, DEFAULT_PAGE_LIMITS, TIMERS, type Limits, type PageLimits } from "./limits.js";
import { editsOf, Producer, type Produced } from "./producer.js";
import type { Capability } from "./protocol.js";
import { batchRecord, ENDED, logRecord, readOutcome, readStored, requestRecord, type Command, type InputItem } from "./records.js";
import type { PageContext } from "./site.js";
import { controlOf, elementOfTag, takesClicks, type Tree, type TreeNode } from "./tree.js";
import { COMMANDS, ENUMS, PROPERTIES, type PropName } from "./vocab.js";
import { concat } from "./wire.js";

// ---- what a page is written with ----------------------------------------------------------

/** Who is asking: the headers and cookies of one request. A page's token is not among them. */
export interface PageRequest {
  /** Header `name` (in any case), several joined with `, `; `undefined` when there is none. */
  header(name: string): string | undefined;
  /** Cookie `name`, as it was sent; `undefined` when there is none. */
  cookie(name: string): string | undefined;
}

/** What `start` gets: the page's address and the request that loads it. */
export interface StartContext extends PageContext {
  readonly request: PageRequest;
}

interface EventBase {
  /** The key of the node it is about, which named the handler. */
  readonly key: string;
  /** The keys on the way to that node, from the root's (nodes without one left out), its own last: which row of a list, say. */
  readonly keys: readonly string[];
}

/** A clickable node was clicked or activated. */
export interface ClickEvent extends EventBase {
  readonly type: "click";
}

/** A text input reported its text (as its `report` property asks). */
export interface ValueEvent extends EventBase {
  readonly type: "value";
  readonly value: string;
}

/** The user flipped a checkbox or switch, or opened or closed a disclosure that reports it (`true` or `false`), or chose an option (its `value`). */
export interface ChangeEvent extends EventBase {
  readonly type: "change";
  readonly state: boolean | string | undefined;
}

/** The user submitted a form. Its named controls are all there, with the state the user left each in. */
export interface SubmitEvent extends EventBase {
  readonly type: "submit";
  readonly fields: ReadonlyMap<string, ControlState>;
  /** The text of text input `name`. */
  text(name: string): string;
  /** Whether checkbox or switch `name` is on. */
  on(name: string): boolean;
  /** The option chosen in radio group or select `name`, `undefined` when none is. */
  chosen(name: string): string | undefined;
}

/**
 * The rows of a list that show, and those around them: the ones the browser asks the list to
 * hold, `last` included. Rendered with fewer or others, the list shows room where they would be.
 */
export interface ViewportEvent extends EventBase {
  readonly type: "viewport";
  readonly first: number;
  readonly last: number;
}

/** The time of a timer came that the page started (`HandlerContext.timer`). */
export interface TimerEvent {
  readonly type: "timer";
  /** The name it was started with. */
  readonly name: string;
}

/** The origin's key-value store, in the browser. Needs the capability `OriginKvStore`. */
export interface OriginStore {
  get(key: string): Promise<string | undefined>;
  set(key: string, value: string): Promise<void>;
  remove(key: string): Promise<void>;
}

/**
 * What a handler gets besides the state and its event. A request to the browser is answered
 * after a round trip; one that fails rejects with a `RequestError`.
 */
export interface HandlerContext<S> {
  /** The page's address. */
  readonly page: PageContext;
  /**
   * Who is asking: the request that carried the event, never the page's load. After waiting for
   * an answer of the browser, the request that brought the answer.
   */
  readonly request: PageRequest;
  /** Aborted when the page ends, for work that should not outlive it. */
  readonly signal: AbortSignal;
  /** Makes `state` the page's state and draws it while the handler works on. Without effect once the handler has finished. */
  show(state: S): void;
  /** Writes a line to the page's console in the browser. */
  log(line: string): void;
  /** Asks the browser to go to `target`: a path of this origin or an `https:` URL. Needs the capability `Navigator`. */
  navigate(target: string): Promise<void>;
  readonly store: OriginStore;
  /**
   * Has the browser call the page again in `ms` milliseconds, or with `repeat` every time as many
   * pass: the page's `on.timer[name]` handles it. A page has one timer of each name (starting it
   * again starts it over), at most `TIMERS.max` at once, and none shorter than `TIMERS.shortest`.
   * One that is out of sight is not called: what came meanwhile comes once when it is shown again.
   */
  timer(name: string, ms: number, options?: { readonly repeat?: boolean }): void;
  /** Stops the timer `name`, if it runs. It is not handled any more, also when its time came already. */
  stopTimer(name: string): void;
}

/** Takes the page's state and an event and gives the next state. The state it was given stays as it was. */
export type Handler<S, E> = (state: S, event: E, ctx: HandlerContext<S>) => S | Promise<S>;

/** A page's handlers: for each kind of event, by the `key` of the node it is about, or a timer's name. */
export interface Handlers<S> {
  readonly click?: Readonly<Record<string, Handler<S, ClickEvent>>>;
  readonly value?: Readonly<Record<string, Handler<S, ValueEvent>>>;
  readonly change?: Readonly<Record<string, Handler<S, ChangeEvent>>>;
  readonly submit?: Readonly<Record<string, Handler<S, SubmitEvent>>>;
  readonly viewport?: Readonly<Record<string, Handler<S, ViewportEvent>>>;
  readonly timer?: Readonly<Record<string, Handler<S, TimerEvent>>>;
}

/** What a page that watches something here begins with. */
export interface WatchContext<S> {
  /** The page's address. */
  readonly page: PageContext;
  /** The page's state as it was loaded: who is asking, say. */
  readonly state: S;
  /** Aborted when the page ends. */
  readonly signal: AbortSignal;
  /** Says that what the page shows may have changed. It costs nothing, whoever calls it and however often: `changed` runs once for all the calls before it. */
  wake(): void;
  /** Says that nothing will change any more: the page watches no longer. */
  done(): void;
}

/**
 * How a page follows what changes here with no event of its user: the state of an order, a
 * queue, what somebody else writes. How the change reaches the browser is not the page's to say.
 */
export interface Watch<S> {
  /** Begins, once, when a browser has the page open: whatever tells of a change is to call `wake`. Gives back how to stop, if there is something to stop: it is called once, when the page ends or is `done`. */
  start(ctx: WatchContext<S>): (() => void) | void;
  /**
   * Runs after `wake`, as a handler without an event, and gives the next state. It runs for a
   * browser that shows the page and not more often than the site lets it: a wake that nobody
   * would see waits, and all of them count as one. It also runs once to begin with, for what
   * changed since the page was loaded. Its `request` is the last one the page got.
   */
  readonly changed: (state: S, ctx: HandlerContext<S>) => S | Promise<S>;
}

/** A page whose logic runs on this server (`docs/PROTOCOL.md`, section 11). */
export interface LivePage<S> {
  readonly route: string;
  /** What the page may ask of the browser. */
  readonly capabilities?: readonly Capability[];
  /** The page's state for a request. Throws a `Refusal` (`403`) or a `LoadError` (its status) to answer with that; anything else thrown is a `500`. */
  start(ctx: StartContext): S | Promise<S>;
  /** What the page shows in `state`. Called again after each change; it changes nothing itself. */
  render(state: S): Desc;
  /** Runs once when a browser has the page open, as a handler without an event: what needs the browser's store, say. */
  readonly opened?: (state: S, ctx: HandlerContext<S>) => S | Promise<S>;
  /** The handlers. They run one at a time: an event waits for the handler before it. A `Refusal` thrown ends the page with its message; anything else thrown ends it as failed. */
  readonly on?: Handlers<S>;
  /** What the page follows while a browser has it open. */
  readonly watch?: Watch<S>;
}

/** `page` as it is: a way to write one down with the type of its state taken from its `start`. */
export function livePage<S>(page: LivePage<S>): LivePage<S> {
  return page;
}

// ---- one page, open -----------------------------------------------------------------------

/** Why a page's own code or its bounds ended it, as its browser is told. */
export interface RunEnd {
  readonly why: keyof typeof ENDED;
  readonly message: string;
}

type Life = { readonly is: "running" } | { readonly is: "over"; readonly end: RunEnd | undefined };

/** A handler that runs: who it works for, and how many of its requests the browser has not answered. */
interface Job {
  request: PageRequest;
  waiting: number;
}

/** A request to the browser that waits for its answer, kept as its record: a browser that lost it gets it again. */
interface Waiting {
  readonly record: Uint8Array;
  /** The handler that waits for the answer; none waits for a timer. */
  readonly job: Job | undefined;
  /** Where it is: to go down for the first time, to go down again, or down. */
  at: "new" | "again" | "sent";
  answer(outcome: number, body: Uint8Array): void;
  end(): void;
}

/** A timer that runs: the request that started it, and whether it comes more than once. */
interface Timer {
  readonly number: number;
  readonly repeats: boolean;
}

/** Whether the page follows something here. */
type Watching =
  | { readonly is: "off" }
  /** `stop` is there once `start` gave it. */
  | { readonly is: "on"; stop: (() => void) | undefined };

/** What a run needs besides its page. */
export interface RunOptions {
  readonly limits?: Limits;
  /** The vocabulary level of the browser whose page it is, for as long as it runs: 0, for one that did not say, unless given. */
  readonly level?: number;
  readonly pageLimits?: PageLimits;
  /** Where failures of the page's code go. */
  readonly log?: (message: string) => void;
  /** Where what an author should know once per page goes: `about` says what it is about. */
  readonly note?: (about: string, message: string) => void;
}

/** Log lines one output carries: a browser keeps no more. */
const MAX_LOG_LINES = 64;
/** What an output may hold besides its batch (`docs/GUEST.md`, section 6). */
const OUTPUT_ROOM = 64 << 10;
/** Patches of several renders up to this many bytes go as they are, however small the page. */
const SMALL_PATCHES = 64 << 10;

function isPromise<T>(v: T | Promise<T>): v is Promise<T> {
  return typeof v === "object" && v !== null && "then" in v && typeof v.then === "function";
}

/** `p`, which nobody has to wait for: its rejection never counts as unhandled. */
function optional<T>(p: Promise<T>): Promise<T> {
  p.catch(() => {});
  return p;
}

function why(err: unknown): string {
  return err instanceof Error ? (err.stack ?? err.message) : String(err);
}

/** One page someone has open: its state, its view, its handlers at work, and what waits to go down. */
export class PageRun<S> {
  private life: Life = { is: "running" };
  private readonly producer: Producer;
  /** The state changed (or the browser reported) since the last render. */
  private dirty = false;
  /** The batches of the renders since the last output, one after another. */
  private patches: Produced[] = [];
  /** The browser needs the whole view: it lost an output, or refused one. */
  private whole = false;
  private job: Job | undefined;
  private watched: Watching = { is: "off" };
  /** Something the page shows may have changed since `changed` last ran. */
  private woken = false;
  /** Who asked last. */
  private asker: PageRequest = { header: () => undefined, cookie: () => undefined };
  /** The events that wait for the handler that runs. */
  private readonly inbox = new Inbox();
  private readonly requests = new Map<number, Waiting>();
  /** The timers that run, by name: until one is stopped, has been handled for the last time, or was refused. */
  private readonly timers = new Map<string, Timer>();
  private lastRequest = 0;
  private logs: Uint8Array[] = [];
  private logsLost = 0;
  /** Bytes of the requests that wait. */
  private asked = 0;
  private readonly aborter = new AbortController();
  private listener: (() => void) | undefined;

  private readonly limits: Limits;
  private readonly bounds: PageLimits;

  constructor(
    private readonly page: LivePage<S>,
    private readonly context: PageContext,
    private state: S,
    private readonly options: RunOptions = {},
  ) {
    this.limits = options.limits ?? DEFAULT_LIMITS;
    this.bounds = options.pageLimits ?? DEFAULT_PAGE_LIMITS;
    this.producer = new Producer(this.limits, options.level);
  }

  /** The page's first frame: a snapshot. Throws what the render throws. */
  first(): Uint8Array {
    return this.producer.render(this.page.render(this.state)).bytes;
  }

  /** Why the page's own code or its bounds ended it; `undefined` while it runs, and when it was ended from outside. */
  get end(): RunEnd | undefined {
    return this.life.is === "over" ? this.life.end : undefined;
  }

  /** Whether a handler runs, whatever it waits for. */
  get handling(): boolean {
    return this.job !== undefined;
  }

  /** Whether a handler works at something of its own. One that asked the browser for something counts as waiting for it: the browser's answer brings the next request. */
  get working(): boolean {
    return this.job !== undefined && this.job.waiting === 0;
  }

  /** Whether the page may draw with nothing that comes up: it follows something, or was told of a change and has not run for it. */
  get watching(): boolean {
    return this.life.is === "running" && (this.watched.is === "on" || this.woken);
  }

  /** Whether the browser is to get the whole view next. */
  get owed(): boolean {
    return this.life.is === "running" && this.whole;
  }

  /** Whether something waits to go down. */
  get pending(): boolean {
    if (this.life.is === "over") return false;
    return this.dirty || this.whole || this.patches.length > 0 || this.logs.length > 0 || [...this.requests.values()].some((r) => r.at !== "sent");
  }

  /** Calls `listener` whenever there may be something new to `take`, or the page stops working or ends. One at a time. */
  watch(listener: (() => void) | undefined): void {
    this.listener = listener;
  }

  /** A browser has the page, by `request`, which loaded it: it begins to follow what it watches, and its `opened` runs. */
  opened(request: PageRequest): void {
    this.asker = request;
    this.follow();
    const { opened } = this.page;
    if (opened !== undefined && this.life.is === "running") this.work(request, (ctx) => opened(this.state, ctx));
  }

  /**
   * Takes in what an events request brought: the events in order, as they would have waited. The
   * answers go first: a handler that waits for one goes on after this, and a timer that is done is
   * over here when its last event was handled, not when the browser says so.
   */
  input(items: readonly InputItem[], request: PageRequest): void {
    this.asker = request;
    const came = new Inbox();
    for (const item of items) {
      if (this.life.is === "over") return;
      switch (item.input) {
        case "resync":
          this.resend();
          break;
        case "response":
          this.answered(item.request, item.outcome, item.body, request);
          break;
        case "event":
          came.push({ event: item.event, bytes: item.bytes, request });
          break;
      }
    }
    for (let q = came.shift(); q !== undefined; q = came.shift()) this.arrived(q);
  }

  /** A request came that brings nothing and waits for what the page draws. */
  held(request: PageRequest): void {
    this.asker = request;
  }

  /** Runs `changed` when the page was woken since it last did, and no handler runs. Says whether it did. */
  rouse(): boolean {
    const { watch } = this.page;
    if (watch === undefined || !this.woken || this.job !== undefined || this.life.is === "over") return false;
    this.woken = false;
    this.work(this.asker, (ctx) => watch.changed(this.state, ctx));
    // (One that did not have to wait is done, and events that came while it ran were none.)
    return true;
  }

  /** The next output is the whole view and every request that still waits for its answer: the browser may have lost any of what went down. */
  resend(): void {
    this.whole = true;
    for (const r of this.requests.values()) if (r.at === "sent") r.at = "again";
  }

  /** What the page drew and asked for since the last output, as one output's records; `undefined` when there is nothing, or the page is over. */
  take(): Uint8Array[] | undefined {
    if (!this.refresh()) return undefined;
    const out: Uint8Array[] = [];
    let room = this.limits.maxBatchBytes + OUTPUT_ROOM;
    const add = (record: Uint8Array): boolean => {
      if (record.length > room) return false;
      room -= record.length;
      out.push(record);
      return true;
    };
    if (this.whole) {
      try {
        add(batchRecord("snapshot", this.producer.snapshot().bytes));
      } catch (err) {
        this.failed(err, "its view cannot be sent whole");
        return undefined;
      }
      this.whole = false;
      this.patches = [];
    } else if (this.patches.length > 0) {
      add(batchRecord("patch", concat(this.patches.map((p) => p.bytes))));
      this.patches = [];
    }
    for (const r of this.requests.values()) {
      if (r.at === "sent") continue;
      if (!add(r.record)) return out;
      r.at = "sent";
    }
    if (this.logsLost > 0) this.logs[this.logs.length - 1] = logRecord(`(${this.logsLost + 1} more lines were not kept)`);
    this.logsLost = 0;
    while (this.logs.length > 0 && add(this.logs[0]!)) this.logs.shift();
    return out.length > 0 ? out : undefined;
  }

  /** Ends the page from outside. What its handlers still do is dropped. */
  stop(): void {
    this.finish(undefined);
  }

  /** The one way a page ends. */
  private finish(end: RunEnd | undefined): void {
    if (this.life.is === "over") return;
    this.life = { is: "over", end };
    this.unfollow();
    this.woken = false;
    this.job = undefined;
    this.inbox.clear();
    this.patches = [];
    this.logs = [];
    this.asked = 0;
    const waiting = [...this.requests.values()];
    this.requests.clear();
    this.timers.clear();
    for (const r of waiting) r.end();
    this.aborter.abort(new RequestError("page_ended", "the page ended"));
    this.changed();
  }

  private failed(err: unknown, what: string): void {
    if (err instanceof Refusal) {
      this.finish({ why: "refused", message: [...err.message].slice(0, 1000).join("") });
      return;
    }
    // The browser is told only that it failed.
    if (this.life.is === "running") this.options.log?.(`the page at ${this.context.path} (${this.page.route}) ended: ${what}: ${why(err)}`);
    this.finish({ why: "failed", message: "the page failed on its server" });
  }

  private changed(): void {
    this.listener?.();
  }

  /** Begins to follow what the page watches. */
  private follow(): void {
    const { watch } = this.page;
    if (watch === undefined || this.life.is === "over") return;
    const on: Watching = { is: "on", stop: undefined };
    this.watched = on;
    // What changed between the page's state and this is seen too.
    this.woken = true;
    try {
      const stop = watch.start({
        page: this.context,
        state: this.state,
        signal: this.aborter.signal,
        wake: () => {
          if (this.watched !== on || this.woken) return;
          this.woken = true;
          this.changed();
        },
        done: () => {
          if (this.watched !== on) return;
          this.unfollow();
          this.changed();
        },
      });
      if (typeof stop !== "function") return;
      // It may have been done before it was begun.
      if (this.watched === on) on.stop = stop;
      else this.stopFollowing(stop);
    } catch (err) {
      this.failed(err, "it could not begin to watch");
    }
  }

  /** The one way it stops following. */
  private unfollow(): void {
    const was = this.watched;
    this.watched = { is: "off" };
    if (was.is === "on" && was.stop !== undefined) this.stopFollowing(was.stop);
  }

  private stopFollowing(stop: () => void): void {
    try {
      stop();
    } catch (err) {
      this.options.log?.(`the page at ${this.context.path} (${this.page.route}) could not stop watching: ${why(err)}`);
    }
  }

  /** Renders the state if it changed. Says whether the page still runs. */
  private refresh(): boolean {
    if (this.life.is === "over") return false;
    if (!this.dirty) return true;
    this.dirty = false;
    try {
      const patch = this.producer.render(this.page.render(this.state));
      if (patch.bytes.length > 0) this.patches.push(patch);
      // Several renders' patches that come to more than the whole view, or than a batch may be: the
      // view goes instead, and a page whose view is too long as well ends there. Both count as the
      // browser writes them out, which is what its limit on a batch is for.
      const size = this.patches.reduce((n, p) => n + p.plainLength, 0);
      if (this.patches.length > 1 && size > SMALL_PATCHES && size > Math.min(this.producer.snapshotLength, this.limits.maxBatchBytes)) {
        this.whole = true;
        this.patches = [];
      }
      return true;
    } catch (err) {
      this.failed(err, "its render failed");
      return false;
    }
  }

  // ---- handlers ---------------------------------------------------------------------------

  /** Bytes of the events and requests that wait. */
  private get queued(): number {
    return this.inbox.bytes + this.asked;
  }

  /** An event came up: it is handled now, waits for the handler that runs, or is dropped when the view as it is takes no such event. */
  private arrived(q: Queued): void {
    if (!this.takes(q.event)) return;
    if (this.job === undefined) {
      this.handle(q);
      return;
    }
    this.inbox.push(q);
    if (this.inbox.length > this.bounds.maxEvents || this.queued > this.bounds.maxQueuedBytes) {
      this.finish({ why: "evicted", message: "the page has more events waiting than its server keeps" });
    }
  }

  /** Handles the events that wait, up to one whose handler takes its time. */
  private drain(): void {
    while (this.life.is === "running" && this.job === undefined) {
      const q = this.inbox.shift();
      if (q === undefined) return;
      // The handler before it may have changed what the view takes.
      if (this.takes(q.event)) this.handle(q);
    }
  }

  /**
   * Calls the handler of an event the view takes. A control's state goes into the view first,
   * so what the page writes next says which edit it has heard of; one no handler hears of stays
   * the browser's alone, and the page writes over nothing it was not told.
   */
  private handle({ event, request }: Queued): void {
    if (event.event === "timer") {
      const name = this.timerOf(event.timer);
      if (name === undefined) return;
      if (!this.timers.get(name)!.repeats) this.timers.delete(name);
      // It was not started without one.
      const handler = this.timerHandler(name)!;
      this.work(request, (ctx) => handler(this.state, { type: "timer", name }, ctx));
      return;
    }
    const tree = this.producer.tree;
    const key = str(tree.get(event.node)!, "key");
    const on = this.page.on ?? {};
    const call = <E extends EventBase>(type: keyof Handlers<S>, handlers: Readonly<Record<string, Handler<S, E>>> | undefined, make: (base: EventBase) => E): void => {
      if (key === undefined || handlers === undefined || !Object.hasOwn(handlers, key)) {
        // A checkbox tells of every flip, also in a form that is only read when it is submitted.
        if (type === "change") return;
        const node = key === undefined ? "a node without a key" : `the node with key ${JSON.stringify(key)}`;
        this.options.note?.(type, `a ${type} on ${node} has no handler in the page at ${this.page.route} (said once per page and kind of event)`);
        return;
      }
      const e = make({ key, keys: keysTo(tree, event.node) });
      this.work(request, (ctx) => handlers[key]!(this.state, e, ctx));
    };
    switch (event.event) {
      case "click":
        return call<ClickEvent>("click", on.click, (b) => ({ ...b, type: "click" }));
      case "value":
        return call<ValueEvent>("value", on.value, (b) => {
          this.saw(event.node, event.edits, { text: event.value });
          return { ...b, type: "value", value: event.value };
        });
      case "change":
        return call<ChangeEvent>("change", on.change, (b) => {
          this.saw(event.node, event.edits, event.state);
          const { state } = event;
          return { ...b, type: "change", state: typeof state === "boolean" ? state : "chosen" in state ? state.chosen : state.text };
        });
      case "submit":
        return call<SubmitEvent>("submit", on.submit, (b) => ({ ...b, ...submitted(this.page.route, this.fields(event.node, event.fields)) }));
      case "viewport":
        return call<ViewportEvent>("viewport", on.viewport, (b) => ({ ...b, type: "viewport", first: event.first, last: event.last }));
      case "unknown":
        return;
    }
  }

  private saw(node: number, edits: number, state: ControlState): void {
    if (this.producer.saw(node, edits, state)) this.dirty = true;
  }

  /** Runs `f` as the page's one handler. */
  private work(request: PageRequest, f: (ctx: HandlerContext<S>) => S | Promise<S>): void {
    const job: Job = { request, waiting: 0 };
    this.job = job;
    const failed = (err: unknown): void => {
      if (this.job === job) this.failed(err, "a handler failed");
    };
    try {
      const next = f(this.contextFor(job));
      if (!isPromise(next)) {
        this.settled(job, next);
        return;
      }
      next.then((state) => {
        if (this.job !== job) return;
        this.settled(job, state);
        this.drain();
        this.changed();
      }, failed).catch(failed);
    } catch (err) {
      failed(err);
    }
  }

  private settled(job: Job, state: S): void {
    if (this.job !== job) return;
    this.state = state;
    this.dirty = true;
    this.job = undefined;
  }

  private contextFor(job: Job): HandlerContext<S> {
    const ask = (command: Parameters<typeof this.ask>[1]) => this.ask(job, command);
    const { context, aborter } = this;
    return {
      page: context,
      get request() {
        return job.request;
      },
      signal: aborter.signal,
      show: (state) => {
        if (this.job !== job) return;
        this.state = state;
        this.dirty = true;
        this.changed();
      },
      log: (line) => {
        if (this.life.is === "over") return;
        if (this.logs.length < MAX_LOG_LINES) this.logs.push(logRecord(line));
        else this.logsLost += 1;
        this.changed();
      },
      navigate: (target) => optional(ask({ command: "navigate", target }).then(() => undefined)),
      store: {
        get: (key) => optional(ask({ command: "store_get", key }).then(stored)),
        set: (key, value) => optional(ask({ command: "store_set", key, value }).then(() => undefined)),
        remove: (key) => optional(ask({ command: "store_remove", key }).then(() => undefined)),
      },
      timer: (name, ms, options) => this.startTimer(name, ms, options?.repeat ?? false),
      stopTimer: (name) => this.stopTimer(name),
    };
  }

  // ---- requests to the browser ------------------------------------------------------------

  private ask(job: Job, command: Exclude<Command, { command: "start_timer" | "stop_timer" }>): Promise<Uint8Array> {
    return new Promise((resolve, reject) => {
      if (this.life.is === "over") throw new RequestError("page_ended", "the page ended");
      const needs = COMMANDS[command.command].capability;
      if (!(this.page.capabilities ?? []).includes(needs)) {
        throw new RequestError("not_sent", `the page at ${this.page.route} does not list the capability ${needs}, which ${command.command} needs`);
      }
      this.send(command, job, {
        answer: (outcome, body) => {
          const o = readOutcome(outcome, body);
          if (o.ok) resolve(o.body);
          else reject(new RequestError(o.failure, o.message, o.status));
        },
        end: () => reject(new RequestError("page_ended", "the page ended before the browser answered")),
      });
    });
  }

  /** Puts a request of `command` among those that wait for the browser, and gives its number. */
  private send(command: Command, job: Job | undefined, then: Pick<Waiting, "answer" | "end">): number {
    if (this.requests.size >= this.bounds.maxRequests) {
      throw new RequestError("too_many", `${this.requests.size} requests wait for the browser, which is as many as may`);
    }
    const number = this.lastRequest + 1;
    const record = requestRecord(number, command);
    if (record.length > OUTPUT_ROOM + this.limits.maxBatchBytes || this.queued + record.length > this.bounds.maxQueuedBytes) {
      throw new RequestError("too_many", `the requests that wait for the browser would hold more than ${this.bounds.maxQueuedBytes} bytes`);
    }
    this.lastRequest = number;
    this.asked += record.length;
    if (job !== undefined) job.waiting += 1;
    this.requests.set(number, { record, job, at: "new", ...then });
    this.changed();
    return number;
  }

  /** The browser answered request `number`. An answer to none that waits for one is dropped. */
  private answered(number: number, outcome: number, body: Uint8Array, request: PageRequest): void {
    const waiting = this.requests.get(number);
    if (waiting === undefined || waiting.at === "new") return;
    this.requests.delete(number);
    this.asked -= waiting.record.length;
    if (waiting.job !== undefined) {
      waiting.job.waiting -= 1;
      waiting.job.request = request;
    }
    waiting.answer(outcome, body.slice());
  }

  // ---- timers -----------------------------------------------------------------------------

  private startTimer(name: string, ms: number, repeats: boolean): void {
    if (this.life.is === "over") return;
    if (this.timerHandler(name) === undefined) throw new SiteError(`the page at ${this.page.route} has no timer handler named \`${name}\``);
    if (!(ms >= 0)) throw new SiteError(`${ms} milliseconds is no time to wait`);
    this.stopTimer(name);
    if (this.timers.size >= TIMERS.max) throw new RequestError("too_many", `${this.timers.size} timers run, which is as many as may`);
    const afterMs = Math.min(Math.max(Math.ceil(ms), TIMERS.shortest), 0xffff_ffff);
    const number = this.send({ command: "start_timer", afterMs, repeats }, undefined, {
      // Done as it should be, it was stopped, or its event came first: that one ends it here.
      answer: (outcome, body) => {
        const o = readOutcome(outcome, body);
        if (o.ok) return;
        if (this.timers.get(name)?.number === number) this.timers.delete(name);
        this.options.note?.("timer", `the timer \`${name}\` of the page at ${this.page.route} does not run: ${o.message} (said once per page)`);
      },
      end: () => {},
    });
    this.timers.set(name, { number, repeats });
  }

  private stopTimer(name: string): void {
    const timer = this.timers.get(name);
    if (timer === undefined) return;
    this.timers.delete(name);
    const start = this.requests.get(timer.number);
    if (start?.at === "new") {
      // The browser never heard of it.
      this.requests.delete(timer.number);
      this.asked -= start.record.length;
      return;
    }
    this.send({ command: "stop_timer", timer: timer.number }, undefined, { answer: () => {}, end: () => {} });
  }

  /** The name of the timer that request `number` started, while it runs. */
  private timerOf(number: number): string | undefined {
    for (const [name, timer] of this.timers) if (timer.number === number) return name;
    return undefined;
  }

  private timerHandler(name: string): Handler<S, TimerEvent> | undefined {
    const timers = this.page.on?.timer;
    return timers !== undefined && Object.hasOwn(timers, name) ? timers[name] : undefined;
  }

  // ---- what the view takes ----------------------------------------------------------------

  /**
   * Whether the page as it is takes `event`: its timer runs, or its node is there and is one the
   * user can do that to now. The browser may have drawn an older view when the user acted, and a client may say
   * anything, so an event the view does not take is dropped, never an error.
   */
  private takes(event: ViewEvent): boolean {
    if (!this.refresh()) return false;
    if (event.event === "timer") return this.timerOf(event.timer) !== undefined;
    const tree = this.producer.tree;
    const node = tree.get(event.node);
    if (node === undefined) return false;
    switch (event.event) {
      case "click":
        return takesClicks(node.kind) && flag(node, "clickable") && !(elementOfTag(node.kind.element) === "button" && isOff(node));
      case "value":
        return event.edits >= editsOf(node) && userMayGive(tree, node, { text: event.value });
      case "change":
        return event.edits >= editsOf(node) && controlOf(node.kind.element) !== "text" && reportsChange(node) && userMayGive(tree, node, event.state);
      case "submit":
        return elementOfTag(node.kind.element) === "form" && [...within(tree, event.node)].some(([, n]) => elementOfTag(n.kind.element) === "button" && flag(n, "submits") && !isOff(n));
      case "viewport":
        // The list may have fewer rows by now: the browser asks again once it knows.
        return (
          elementOfTag(node.kind.element) === "list" && event.first <= event.last && event.last < rowsOf(node) && event.last - event.first < this.limits.maxListRows
        );
      case "unknown":
        return false;
    }
  }

  /** The state of each named control of form `form`: what the browser says it is in, disabled ones too, and what the view holds where that cannot be. */
  private fields(form: number, sent: readonly SubmitField[]): Map<string, ControlState> {
    const tree = this.producer.tree;
    const byNode = new Map(sent.map((f) => [f.node, f]));
    const out = new Map<string, ControlState>();
    for (const [id, node] of [...within(tree, form)]) {
      const held = stateOf(node);
      const name = str(node, "name");
      // What is open is no answer to a form.
      if (held === undefined || name === undefined || elementOfTag(node.kind.element) === "disclosure") continue;
      const f = byNode.get(id);
      if (f === undefined || f.edits < editsOf(node) || !canBe(tree, node, f.state)) {
        out.set(name, held);
        continue;
      }
      out.set(name, f.state);
      this.saw(id, f.edits, f.state);
    }
    return out;
  }
}

function stored(body: Uint8Array): string | undefined {
  try {
    return readStored(body);
  } catch {
    throw new RequestError("error", "the browser's answer is malformed");
  }
}

/** A submit's fields, and the ways to read one by its name. */
function submitted(route: string, fields: ReadonlyMap<string, ControlState>): Omit<SubmitEvent, "key" | "keys"> {
  const field = (name: string): ControlState => {
    const s = fields.get(name);
    if (s === undefined) throw new SiteError(`the submitted form of ${route} has no control named \`${name}\``);
    return s;
  };
  const wrong = (name: string, what: string) => new SiteError(`the control named \`${name}\` of ${route} is not ${what}`);
  return {
    type: "submit",
    fields,
    text: (name) => {
      const s = field(name);
      if (typeof s === "boolean" || !("text" in s)) throw wrong(name, "a text input");
      return s.text;
    },
    on: (name) => {
      const s = field(name);
      if (typeof s !== "boolean") throw wrong(name, "a checkbox or switch");
      return s;
    },
    chosen: (name) => {
      const s = field(name);
      if (typeof s === "boolean" || !("chosen" in s)) throw wrong(name, "a radio group or select");
      return s.chosen;
    },
  };
}

function flag(node: TreeNode, name: PropName): boolean {
  const v = node.props.get(PROPERTIES[name].tag);
  return v?.type === "bool" && v.value;
}

function str(node: TreeNode, name: PropName): string | undefined {
  const v = node.props.get(PROPERTIES[name].tag);
  return v?.type === "string" ? v.value : undefined;
}

/** How many rows list `node` says it has. */
function rowsOf(node: TreeNode): number {
  const v = node.props.get(PROPERTIES.total_rows.tag);
  return v?.type === "count" ? v.value : 0;
}

/** A button that takes nothing now. */
function isOff(node: TreeNode): boolean {
  return flag(node, "disabled") || flag(node, "pending");
}

/** The keys from the root to node `id`, nodes without one left out. */
function keysTo(tree: Tree, id: number): string[] {
  const keys: string[] = [];
  for (let at = id; at !== 0; ) {
    const node = tree.get(at);
    if (node === undefined) break;
    const key = str(node, "key");
    if (key !== undefined) keys.push(key);
    at = node.parent;
  }
  return keys.reverse();
}

/** Every node under `top`, in tree order. */
function* within(tree: Tree, top: number): Generator<[number, TreeNode]> {
  const stack = [...(tree.get(top)?.children ?? [])].reverse();
  while (stack.length > 0) {
    const id = stack.pop()!;
    const node = tree.get(id);
    if (node === undefined) continue;
    yield [id, node];
    stack.push(...[...(node.children ?? [])].reverse());
  }
}

/** The state the view holds for a control; `undefined` for a node that is none. */
function stateOf(node: TreeNode): ControlState | undefined {
  switch (controlOf(node.kind.element)) {
    case "text":
      return { text: node.text ?? "" };
    case "check":
      return flag(node, "checked");
    case "choice":
      return { chosen: str(node, "value") };
    case undefined:
      return undefined;
  }
}

/** Whether `state` is one that control `node` can be in: its own kind of state, within what the page declared for it. */
function canBe(tree: Tree, node: TreeNode, state: ControlState): boolean {
  const kind = controlOf(node.kind.element);
  if (typeof state === "boolean") return kind === "check";
  if ("chosen" in state) return kind === "choice" && (state.chosen === undefined || optionOf(tree, node, state.chosen) !== undefined);
  if (kind !== "text" || (elementOfTag(node.kind.element) === "text_input" && /[\n\r]/.test(state.text))) return false;
  const max = node.props.get(PROPERTIES.max_length.tag);
  // Characters are Unicode scalar values, never more than the string's own length.
  return max?.type !== "count" || state.text.length <= max.value || [...state.text].length <= max.value;
}

/** Whether the page hears of what the user changes in `node`: of a disclosure only when its `report` asks. */
function reportsChange(node: TreeNode): boolean {
  const report = node.props.get(PROPERTIES.report.tag);
  return elementOfTag(node.kind.element) !== "disclosure" || (report?.type === "enum" && report.value !== ENUMS.report.submit.value);
}

/** Whether the user may bring control `node` into `state` now. */
function userMayGive(tree: Tree, node: TreeNode, state: ControlState): boolean {
  if (flag(node, "disabled") || flag(node, "read_only") || !canBe(tree, node, state)) return false;
  const option = typeof state === "object" && "chosen" in state && state.chosen !== undefined ? optionOf(tree, node, state.chosen) : undefined;
  return option === undefined || !flag(option, "disabled");
}

/** The option of list `node` whose value is `value` (an option without one has the empty value). */
function optionOf(tree: Tree, node: TreeNode, value: string): TreeNode | undefined {
  return (node.children ?? []).map((id) => tree.get(id)!).find((o) => (str(o, "value") ?? "") === value);
}
