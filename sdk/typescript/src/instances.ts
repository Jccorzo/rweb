// The pages a site has open, and the exchange that drives them (`docs/PROTOCOL.md`, section 11):
// a bounded table of page instances by their tokens, and the answer each events request and each
// held request gets.
// An instance is in one state, moved in one place (`#move`):
//
//   idle      no answer is open; ends when it was idle for too long, or gives way when the
//             table is full and it was idle for the longest
//   handling  an answer is open, a held one too; idle again when the answer is over or given up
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
export type RunningPage = Pick<
  PageRun<unknown>,
  "input" | "held" | "rouse" | "take" | "resend" | "stop" | "watch" | "handling" | "working" | "watching" | "owed" | "pending" | "end"
>;

/** The next turn of the event loop: a handler that only waits for what is there already is done by then, and all it did goes down at once. */
function turn(): Promise<void> {
  return new Promise((resolve) => setImmediate(resolve));
}

/** What an answer is the answer to: an events request, over once nothing of the page runs, or a held one, over once the page has drawn as well. */
type Asked = "events" | "change";

/** Where the outputs of an instance have got to, whichever answers they went in. */
interface Pace {
  /** Outputs put into answers since the last events request: with its number, the place of a client that lost none. */
  given: number;
  /** When it may next draw for a held request, having done so a moment ago. */
  draws: number;
  /** When it may next run for what changed, for the same reason. */
  runs: number;
}

type AnswerState =
  /** Outputs go into it. `wake` calls who waits for the next one. */
  | { readonly is: "open"; wake: (() => void) | undefined }
  /** Nothing is added any more. `last` is the record that says how it ended, until it is taken. */
  | { readonly is: "over"; last: Uint8Array | undefined }
  /** Its client gave it up. */
  | { readonly is: "dropped" };

/**
 * The answer to one request, record by record: each output as the page makes it, then how it
 * ended. It ends when nothing of the page runs (and, to a held request, the page has drawn or
 * follows nothing), when its time or its number of outputs is reached, or with the page; the
 * page is free of it then, however slowly the client reads.
 */
export class PageAnswer implements BodyStream {
  #state: AnswerState = { is: "open", wake: undefined };
  #outputs = 0;
  /** `changed` ran for this answer. */
  #roused = false;
  readonly #asked: Asked;
  readonly #run: RunningPage;
  readonly #pace: Pace;
  readonly #clock: Clock;
  readonly #bounds: PageLimits;
  readonly #done: () => void;
  #cancelTimer: () => void;
  readonly #dropped = new AbortController();

  /** The answer of `run`, whose last one is over, to what was `asked`. `done` is called once, when this one is over or given up. */
  constructor(asked: Asked, run: RunningPage, pace: Pace, clock: Clock, bounds: PageLimits, done: () => void) {
    this.#asked = asked;
    this.#run = run;
    this.#pace = pace;
    this.#clock = clock;
    this.#bounds = bounds;
    this.#done = done;
    run.watch(() => this.#wake());
    this.#cancelTimer = clock.after(asked === "events" ? bounds.answerBound : bounds.waitBound, () => this.#close());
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
        // Read once: what it is too early for by this is what `#woken` waits for.
        const now = this.#clock.now();
        if (this.#rouse(now) && this.#run.handling) continue;
        const out = this.#mayDraw(now) ? this.#run.take() : undefined;
        if (out !== undefined) return this.#give(out);
        if (this.#goesOn()) {
          await this.#woken(s, now);
          continue;
        }
      }
      this.#close();
    }
  }

  /** Whether what the page drew goes down now: to a held request only so often, but for what makes good what its client missed. */
  #mayDraw(now: number): boolean {
    return this.#asked === "events" || this.#run.owed || now >= this.#pace.draws;
  }

  /** Whether the page runs now for what changed: for a held request only so often, and once in the answer to events, which are what that is for: it does not stay open for more. */
  #mayRun(now: number): boolean {
    return this.#asked === "events" ? !this.#roused : now >= Math.max(this.#pace.draws, this.#pace.runs);
  }

  /** Has the page run for what changed. Says whether it did. */
  #rouse(now: number): boolean {
    if (!this.#mayRun(now) || !this.#run.rouse()) return false;
    this.#roused = true;
    this.#pace.runs = this.#clock.now() + this.#bounds.pushInterval;
    return true;
  }

  #give(out: readonly Uint8Array[]): Uint8Array {
    this.#outputs += 1;
    this.#pace.given += 1;
    if (this.#asked === "change") {
      this.#pace.draws = this.#clock.now() + this.#bounds.pushInterval;
      // It waited for this: from here it is open as long as any other.
      if (this.#outputs === 1) {
        this.#cancelTimer();
        this.#cancelTimer = this.#clock.after(this.#bounds.answerBound, () => this.#close());
      }
    }
    return outputRecord(out);
  }

  /** Whether there may be more to put in it. (For a page that rests, what waits to go down is more.) */
  #goesOn(): boolean {
    if (this.#run.working) return true;
    return this.#asked === "change" && (this.#run.pending || (this.#outputs === 0 && this.#run.watching));
  }

  /** Waits for the page to say something, or to have rested when it had not `now`. */
  async #woken(s: Extract<AnswerState, { is: "open" }>, now: number): Promise<void> {
    const rest = this.#asked === "events" ? 0 : Math.max(this.#pace.draws, this.#pace.runs) - now;
    let cancel: (() => void) | undefined;
    await new Promise<void>((resolve) => {
      s.wake = resolve;
      if (rest > 0) cancel = this.#clock.after(rest, () => this.#wake());
    });
    cancel?.();
  }

  /**
   * The client did not get the answer whole. After an events request, what the page drew and
   * asked for may be lost with it, so the page's next output gives everything; who holds a
   * request says itself what it has.
   */
  drop(): void {
    if (this.#asked === "events") this.#run.resend();
    if (this.#state.is === "open") this.#finish({ is: "dropped" });
    else this.#state = { is: "dropped" };
    this.#dropped.abort();
  }

  /** The client sent another request, or its page is gone: nobody reads this one any more. A held one ends as it is, and leaves its connection to the client. */
  giveUp(): void {
    if (this.#asked === "events") this.drop();
    else this.#finish({ is: "over", last: undefined });
  }

  /** Ends the answer with how the page is: gone, at work (or with more to say), or quiet. */
  #close(): void {
    if (this.#state.is !== "open") return;
    const { end, working, pending, watching } = this.#run;
    this.#finish({ is: "over", last: end === undefined ? endRecord(working || pending ? "busy" : "quiet", watching) : endedRecord(end.why, end.message) });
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
  readonly pace: Pace;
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
  /** How many outputs its client has applied since the request before, if it says so. */
  readonly taken?: number | undefined;
  /** Who sent it. */
  readonly request: PageRequest;
}

/** What a held request says: its client's place, which is `taken` outputs after events request `wait`. */
export interface PageHold {
  readonly wait: number;
  readonly taken: number;
  /** Who sent it. */
  readonly request: PageRequest;
}

/** What an events request or a held one gets: nothing for one that is older than the last; an answer; or, for one that broke the exchange, the one record that says the page ended. */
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
    this.#byToken.set(token, { token, run, host, pace: { given: 0, draws: 0, runs: 0 }, phase: { is: "idle", since: this.#clock.now() }, applied: 0 });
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
    const { number, body, taken } = input;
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
    // One sent again gets everything; so does one whose client misses an output.
    if (items === undefined || (taken !== undefined && taken !== entry.pace.given)) entry.run.resend();
    entry.pace.given = 0;
    const answer = this.#answer(entry, "events");
    if (items !== undefined) entry.run.input(items, input.request);
    return { is: "answer", answer };
  }

  /** Holds a request for the page of `token` until the page has drawn (`docs/PROTOCOL.md`, section 11.9). `undefined` when there is no such page now. */
  hold(token: string, hold: PageHold): InputResult | undefined {
    this.find(token);
    const entry = this.#byToken.get(token);
    if (entry === undefined) return undefined;
    const { wait, taken } = hold;
    const says = meaning(entry.applied, wait);
    if (says === "older") return { is: "older" };
    if (says !== "again") return this.#broken(entry, `a request held after request ${wait} came after request ${entry.applied}`);
    if (taken !== entry.pace.given) {
      entry.pace.given = taken;
      entry.run.resend();
    }
    entry.run.held(hold.request);
    return { is: "answer", answer: this.#answer(entry, "change") };
  }

  /** Opens an answer. The client sent another request, so it no longer reads one that is still open. */
  #answer(entry: Entry, asked: Asked): PageAnswer {
    if (entry.phase.is === "handling") entry.phase.answer.giveUp();
    const answer = new PageAnswer(asked, entry.run, entry.pace, this.#clock, this.#bounds, () => this.#answered(entry, answer));
    this.#move(entry, { is: "handling", answer });
    return answer;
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
    if (from.is === "handling" && to.why !== "page_over") from.answer.giveUp();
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
