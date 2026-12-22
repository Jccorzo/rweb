// The pages a site has open, and the exchange that drives them (`docs/PROTOCOL.md`, section 11):
// a bounded table of page instances by their tokens, and the answer each events request gets.
// An instance is in one state, moved in one place (`#move`):
//
//   idle      no answer is open; ends when it was idle for too long, or gives way when the
//             table is full and it was idle for the longest
//   handling  an answer is open; idle again when the answer is over or given up
//   ended     gone, and its token with it
//
// It is made idle, with the page's first frame. The table reads time from one clock.

import { randomBytes } from "node:crypto";

import { systemClock, type Clock } from "./clock.js";
import { InputError } from "./errors.js";
import { DEFAULT_LIMITS, DEFAULT_PAGE_LIMITS, type Limits, type PageLimits } from "./limits.js";
import type { PageRequest, PageRun } from "./live.js";
import { endedRecord, endRecord, outputRecord, readInput, type InputItem } from "./records.js";
import type { BodyStream } from "./request.js";

/** A page as the table drives it: a `PageRun`, whatever its state is. */
export type RunningPage = Pick<PageRun<unknown>, "input" | "take" | "resend" | "stop" | "watch" | "handling" | "working" | "pending" | "end">;

/** The next turn of the event loop: a handler that only waits for what is there already is done by then, and all it did goes down at once. */
function turn(): Promise<void> {
  return new Promise((resolve) => setImmediate(resolve));
}

type AnswerState =
  /** Outputs go into it. `wake` calls who waits for the next one. */
  | { readonly is: "open"; wake: (() => void) | undefined }
  /** Nothing is added any more. `last` is the record that says how it ended, until it is taken. */
  | { readonly is: "over"; last: Uint8Array | undefined }
  /** Its client gave it up. */
  | { readonly is: "dropped" };

/**
 * The answer to one events request, record by record: each output as the page makes it, then
 * how it ended. It ends when nothing of the page runs, when its time or its number of outputs is
 * reached, or with the page; the page is free of it then, however slowly the client reads.
 */
export class PageAnswer implements BodyStream {
  #state: AnswerState = { is: "open", wake: undefined };
  #outputs = 0;
  readonly #run: RunningPage;
  readonly #bounds: PageLimits;
  readonly #done: () => void;
  readonly #cancelTimer: () => void;
  readonly #dropped = new AbortController();

  /** The answer of `run`, whose last one is over. `done` is called once, when this one is over or given up. */
  constructor(run: RunningPage, clock: Clock, bounds: PageLimits, done: () => void) {
    this.#run = run;
    this.#bounds = bounds;
    this.#done = done;
    run.watch(() => this.#wake());
    this.#cancelTimer = clock.after(bounds.answerBound, () => this.#close());
  }

  /** Aborted when the answer is given up. */
  get dropped(): AbortSignal {
    return this.#dropped.signal;
  }

  /** The next record, when there is one; `undefined` after the last, and as soon as the answer is given up. One call at a time. */
  async next(): Promise<Uint8Array | undefined> {
    for (;;) {
      if (this.#run.handling) await turn();
      const s = this.#state;
      if (s.is === "dropped") return undefined;
      if (s.is === "over") {
        const { last } = s;
        s.last = undefined;
        return last;
      }
      if (this.#outputs < this.#bounds.maxAnswerOutputs) {
        const out = this.#run.take();
        if (out !== undefined) {
          this.#outputs += 1;
          return outputRecord(out);
        }
        if (this.#run.working) {
          await new Promise<void>((resolve) => {
            s.wake = resolve;
          });
          continue;
        }
      }
      this.#close();
    }
  }

  /**
   * The client did not get the answer whole: it is gone, or it sent another request. What the
   * page drew and asked for may be lost with it, so the page's next output gives everything.
   */
  drop(): void {
    this.#run.resend();
    if (this.#state.is === "open") this.#finish({ is: "dropped" });
    else this.#state = { is: "dropped" };
    this.#dropped.abort();
  }

  /** Ends the answer with how the page is: gone, at work (or with more to say), or quiet. */
  #close(): void {
    if (this.#state.is !== "open") return;
    const { end, working, pending } = this.#run;
    this.#finish({ is: "over", last: end === undefined ? endRecord(working || pending ? "busy" : "quiet") : endedRecord(end.why, end.message) });
  }

  /** The one way out of `open`. */
  #finish(to: AnswerState): void {
    const from = this.#state;
    if (from.is !== "open") return;
    this.#state = to;
    this.#cancelTimer();
    this.#run.watch(undefined);
    this.#done();
    from.wake?.();
  }

  #wake(): void {
    if (this.#state.is !== "open") return;
    const { wake } = this.#state;
    this.#state.wake = undefined;
    wake?.();
  }
}

/**
 * Why an instance ended: with its page (whose reason the last answer told), by a request that
 * broke the exchange (told in its answer), by its client leaving, or by the table. A token whose
 * instance ended is unknown, whatever the reason.
 */
export type InstanceEnd = "page_over" | "broken" | "left" | "expired" | "evicted" | "closed";

export type InstancePhase =
  | { readonly is: "idle"; readonly since: number }
  | { readonly is: "handling"; readonly answer: PageAnswer }
  | { readonly is: "ended"; readonly why: InstanceEnd };

/** One page someone has open. */
export interface Instance {
  /** The `Host` its page was loaded from. */
  readonly host: string;
  readonly phase: InstancePhase;
  /** The number of the last request applied; 0 before the first. */
  readonly applied: number;
}

interface Entry extends Instance {
  readonly token: string;
  readonly run: RunningPage;
  phase: InstancePhase;
  applied: number;
}

/** What a request's number means for an instance that applied `last` (`docs/PROTOCOL.md`, section 11.2). */
export function meaning(last: number, number: number): "next" | "again" | "older" | "ahead" {
  return number === last + 1 ? "next" : number === last ? "again" : number < last ? "older" : "ahead";
}

/** What an events request brings to its instance. */
export interface PageInput {
  readonly number: number;
  /** The body, or that it was over the bound (and not kept). */
  readonly body: Uint8Array | "too_large";
  /** Who sent it. */
  readonly request: PageRequest;
}

/** What an events request gets: nothing for one that is older than the last; an answer; or, for one that broke the exchange, the one record that says the page ended. */
export type InputResult = { readonly is: "older" } | { readonly is: "answer"; readonly answer: PageAnswer } | { readonly is: "ended"; readonly record: Uint8Array };

export interface InstancesOptions {
  readonly limits?: Limits | undefined;
  readonly pageLimits?: PageLimits | undefined;
  readonly clock?: Clock | undefined;
}

/** The table of open pages. Nothing of it prints a token. */
export class Instances {
  readonly #byToken = new Map<string, Entry>();
  readonly #limits: Limits;
  readonly #bounds: PageLimits;
  readonly #clock: Clock;
  #cancelSweep: (() => void) | undefined;

  constructor(options: InstancesOptions = {}) {
    this.#limits = options.limits ?? DEFAULT_LIMITS;
    this.#bounds = options.pageLimits ?? DEFAULT_PAGE_LIMITS;
    this.#clock = options.clock ?? systemClock;
  }

  /** How many pages it holds. */
  get size(): number {
    return this.#byToken.size;
  }

  /** Takes in `run`, loaded from `host`, and gives its token: 256 bits of the system's randomness. `undefined` when it holds as many pages as it may and none of them is idle. */
  add(run: RunningPage, host: string): string | undefined {
    if (this.#byToken.size >= this.#bounds.maxInstances && !this.#giveWay()) return undefined;
    const token = randomBytes(32).toString("base64url");
    this.#byToken.set(token, { token, run, host, phase: { is: "idle", since: this.#clock.now() }, applied: 0 });
    this.#cancelSweep ??= this.#clock.after(this.#bounds.sweepEvery, () => this.#sweep());
    return token;
  }

  /** The page of `token`, if there is one now: one idle for too long ends here, whether or not it was swept. */
  find(token: string): Instance | undefined {
    const entry = this.#byToken.get(token);
    if (entry !== undefined && this.#expired(entry)) this.#move(entry, { is: "ended", why: "expired" });
    return this.#byToken.get(token);
  }

  /** Gives the page of `token` an events request. `undefined` when there is no such page now. */
  input(token: string, input: PageInput): InputResult | undefined {
    this.find(token);
    const entry = this.#byToken.get(token);
    if (entry === undefined) return undefined;
    const { number, body } = input;
    const says = meaning(entry.applied, number);
    if (says === "older") return { is: "older" };
    if (says === "ahead") return this.#broken(entry, `request ${number} came after request ${entry.applied}`);
    if (body === "too_large") return this.#broken(entry, `the request is over the limit of ${this.#bounds.maxBodyBytes} bytes`);
    let items: InputItem[] | undefined;
    if (says === "next") {
      try {
        items = readInput(body, this.#limits, this.#bounds.maxEvents);
      } catch (err) {
        if (err instanceof InputError) return this.#broken(entry, `the request could not be read: ${err.message}`);
        throw err;
      }
      entry.applied = number;
    }
    // The client sent this one, so it no longer reads the last answer.
    if (entry.phase.is === "handling") entry.phase.answer.drop();
    const answer = new PageAnswer(entry.run, this.#clock, this.#bounds, () => this.#answered(entry, answer));
    this.#move(entry, { is: "handling", answer });
    if (items === undefined) entry.run.resend();
    else entry.run.input(items, input.request);
    return { is: "answer", answer };
  }

  /** Ends the page of `token`: its client left. */
  leave(token: string): void {
    this.#end(token, "left");
  }

  /** Ends the page of `token`, whose load did not go out whole, so that nobody has it. A request for it says that somebody does. */
  forget(token: string): void {
    if (this.#byToken.get(token)?.applied === 0) this.#end(token, "closed");
  }

  /** Ends every page. */
  close(): void {
    for (const token of [...this.#byToken.keys()]) this.#end(token, "closed");
  }

  #end(token: string, why: InstanceEnd): void {
    const entry = this.#byToken.get(token);
    if (entry !== undefined) this.#move(entry, { is: "ended", why });
  }

  /** The answer of `entry` is over or given up. */
  #answered(entry: Entry, answer: PageAnswer): void {
    if (entry.phase.is !== "handling" || entry.phase.answer !== answer) return;
    this.#move(entry, entry.run.end === undefined ? { is: "idle", since: this.#clock.now() } : { is: "ended", why: "page_over" });
  }

  /** The one way an instance changes state. An ended one stays so, and lets go of its token, its page and its answer. */
  #move(entry: Entry, to: InstancePhase): void {
    const from = entry.phase;
    if (from.is === "ended") return;
    entry.phase = to;
    if (to.is !== "ended") return;
    this.#byToken.delete(entry.token);
    // An answer that is still open ends with nothing more; one that is over is its client's to read.
    if (from.is === "handling" && to.why !== "page_over") from.answer.drop();
    entry.run.stop();
    if (this.#byToken.size === 0) {
      this.#cancelSweep?.();
      this.#cancelSweep = undefined;
    }
  }

  #broken(entry: Entry, message: string): InputResult {
    this.#move(entry, { is: "ended", why: "broken" });
    return { is: "ended", record: endedRecord("broken", message) };
  }

  #expired(entry: Entry): boolean {
    return entry.phase.is === "idle" && this.#clock.now() - entry.phase.since >= this.#bounds.idleExpiry;
  }

  /** Ends the page that was idle for the longest. Says whether there was one. */
  #giveWay(): boolean {
    let oldest: { readonly entry: Entry; readonly since: number } | undefined;
    for (const entry of this.#byToken.values()) {
      if (entry.phase.is === "idle" && (oldest === undefined || entry.phase.since < oldest.since)) oldest = { entry, since: entry.phase.since };
    }
    if (oldest === undefined) return false;
    this.#move(oldest.entry, { is: "ended", why: "evicted" });
    return true;
  }

  #sweep(): void {
    this.#cancelSweep = undefined;
    for (const entry of [...this.#byToken.values()]) if (this.#expired(entry)) this.#move(entry, { is: "ended", why: "expired" });
    if (this.#byToken.size > 0) this.#cancelSweep = this.#clock.after(this.#bounds.sweepEvery, () => this.#sweep());
  }
}
