// The records a page's logic exchanges with the browser that shows it (`docs/GUEST.md`,
// sections 2 to 4), and the records of an answer that carries them (`docs/PROTOCOL.md`, section
// 11.3). Input is read whole before any of it counts, with every length checked; output is
// written from what the page made. A page on a server speaks the same records as one in a
// WebAssembly module.

import { InputError, ViewError, type RequestFailure } from "./errors.js";
import { readEvents, type ViewEvent } from "./events.js";
import { DEFAULT_LIMITS, DEFAULT_PAGE_LIMITS, type Limits } from "./limits.js";
import { skippable } from "./ops.js";
import type { BatchKind } from "./producer.js";
import { COMMANDS, ENUMS } from "./vocab.js";
import { ByteReader, ByteWriter, concat, utf8 } from "./wire.js";

/** Input records (`docs/GUEST.md`, section 2). */
const INPUT = { start: 2, events: 4, response: 6, resync: 8 } as const;
/** Output records (section 3). */
const OUTPUT = { log: 1, snapshot: 2, patch: 4, request: 6 } as const;
/** Records of an answer (`docs/PROTOCOL.md`, section 11.3). */
const ANSWER = { output: 2, end: 4, watching: 5, ended: 6 } as const;

/** One thing the input of a page says. */
export type InputItem =
  /** Something the user did. `bytes` is the size of its record. */
  | { readonly input: "event"; readonly event: ViewEvent; readonly bytes: number }
  /** The browser's answer to a request of the page. */
  | { readonly input: "response"; readonly request: number; readonly outcome: number; readonly body: Uint8Array }
  /** The browser refused the last batch: the next one must be a snapshot. */
  | { readonly input: "resync" };

/** Reads the body of an events request: `events`, `response` and `resync` records in any number and order, or nothing; at most `maxEvents` events in all. */
export function readInput(body: Uint8Array, limits: Limits = DEFAULT_LIMITS, maxEvents = DEFAULT_PAGE_LIMITS.maxEvents): InputItem[] {
  const items: InputItem[] = [];
  let events = 0;
  try {
    const r = new ByteReader(body);
    while (r.left > 0) {
      const at = r.offset;
      const tag = r.uleb();
      const payload = r.sized();
      switch (tag) {
        case INPUT.start:
          throw new InputError("start_record", "a page that runs is not started again", at);
        case INPUT.events:
          for (const { event, bytes } of readEvents(payload, { ...limits, maxOps: Math.min(limits.maxOps, maxEvents - events) })) {
            events += 1;
            items.push({ input: "event", event, bytes });
          }
          break;
        case INPUT.response:
          items.push({ input: "response", request: payload.uleb(), outcome: payload.uleb(), body: payload.rest() });
          break;
        case INPUT.resync:
          payload.end();
          items.push({ input: "resync" });
          break;
        default:
          if (!skippable(tag)) throw new InputError("unknown_record", `record tag ${tag} may not be skipped`, at);
      }
    }
  } catch (err) {
    if (err instanceof ViewError) throw new InputError(err.code, err.text, err.offset ?? 0);
    throw err;
  }
  return items;
}

/**
 * What a page may ask of the browser through this package. The contract's other commands are
 * not offered: a page's own functions are the server's (`call`), as are the network and files
 * (`origin_get`, `cross_origin_get`); `clipboard_read`, `clipboard_write` and `pick_file` may come.
 */
export type Command =
  | { readonly command: "navigate"; readonly target: string }
  | { readonly command: "store_get"; readonly key: string }
  | { readonly command: "store_set"; readonly key: string; readonly value: string }
  | { readonly command: "store_remove"; readonly key: string }
  | { readonly command: "start_timer"; readonly afterMs: number; readonly repeats: boolean }
  /** `timer` is the number of the request that started it. */
  | { readonly command: "stop_timer"; readonly timer: number };

function record(tag: number, payload: Uint8Array): Uint8Array {
  return new ByteWriter(payload.length + 8).uleb(tag).uleb(payload.length).bytes(payload).finish();
}

/** The `request` record of `command`, numbered `number`. */
export function requestRecord(number: number, command: Command): Uint8Array {
  const w = new ByteWriter().uleb(number).uleb(COMMANDS[command.command].tag);
  switch (command.command) {
    case "navigate":
      w.bytes(utf8(command.target));
      break;
    case "store_get":
    case "store_remove":
      w.bytes(utf8(command.key));
      break;
    case "store_set": {
      const key = utf8(command.key);
      w.uleb(key.length).bytes(key).bytes(utf8(command.value));
      break;
    }
    case "start_timer":
      w.uleb(command.afterMs).uleb(command.repeats ? 1 : 0);
      break;
    case "stop_timer":
      w.uleb(command.timer);
      break;
  }
  return record(OUTPUT.request, w.finish());
}

/** The most bytes of a log line a browser keeps. */
const MAX_LOG_LINE_BYTES = 4096;

/** The `log` record of a line of output: what a browser would cut is not sent. */
export function logRecord(line: string): Uint8Array {
  let text = utf8(line.toWellFormed());
  if (text.length > MAX_LOG_LINE_BYTES) {
    let end = MAX_LOG_LINE_BYTES - 3;
    // Back to where a character starts.
    while ((text[end]! & 0xc0) === 0x80) end -= 1;
    text = utf8(`${new TextDecoder().decode(text.subarray(0, end))}…`);
  }
  return record(OUTPUT.log, new ByteWriter(text.length + 1).uleb(0).bytes(text).finish());
}

/** The record of a batch. */
export function batchRecord(kind: BatchKind, batch: Uint8Array): Uint8Array {
  return record(OUTPUT[kind], batch);
}

/** An answer's `output` record: `records` are one output's, in order. */
export function outputRecord(records: readonly Uint8Array[]): Uint8Array {
  return record(ANSWER.output, concat(records));
}

/** How an answer ends for a page that lives on: `quiet`, nothing of it runs, or `busy`, its work goes on (or more waits), so the client asks again at once. */
export type AnswerEnd = "quiet" | "busy";

/** An answer's `end` record. `watching`: with the record before it that says the page draws by itself when something changes here. */
export function endRecord(end: AnswerEnd, watching = false): Uint8Array {
  const last = record(ANSWER.end, new ByteWriter().uleb(end === "busy" ? 1 : 0).finish());
  return watching ? concat([record(ANSWER.watching, new Uint8Array(0)), last]) : last;
}

/** Why a page is gone, as an answer says it. */
export const ENDED = {
  /** The page's code gave up. */
  failed: 0,
  /** The page's code refuses the user now. */
  refused: 1,
  /** The request broke the exchange's rules. */
  broken: 2,
  /** The server ended it to stay within its bounds. */
  evicted: 3,
} as const;

/** An answer's `ended` record. */
export function endedRecord(why: keyof typeof ENDED, message: string): Uint8Array {
  return record(ANSWER.ended, new ByteWriter(message.length + 8).uleb(ENDED[why]).bytes(utf8(message.toWellFormed())).finish());
}

/** How a response record says a request ended: `ok`, or a failure with what it says. */
export type Outcome = { readonly ok: true; readonly body: Uint8Array } | { readonly ok: false; readonly failure: RequestFailure; readonly message: string; readonly status?: number };

/** A message that came up, as far as it is one. */
function message(body: Uint8Array): string {
  return new TextDecoder().decode(body.subarray(0, 4096));
}

/** Reads the outcome and body of a response record (`docs/GUEST.md`, section 4). An outcome this vocabulary does not have is an `error`. */
export function readOutcome(outcome: number, body: Uint8Array): Outcome {
  const { ok, refused, unsupported, stale, status } = ENUMS.outcome;
  switch (outcome) {
    case ok.value:
      return { ok: true, body };
    case refused.value:
      return { ok: false, failure: "refused", message: message(body) };
    case unsupported.value:
      return { ok: false, failure: "unsupported", message: "the browser does not carry out this request" };
    case stale.value:
      return { ok: false, failure: "stale", message: "the browser's answer is for another build of the page" };
    case status.value:
      try {
        const r = new ByteReader(body);
        const code = r.uleb();
        return { ok: false, failure: "status", message: message(r.rest()), status: code };
      } catch {
        return { ok: false, failure: "error", message: "the browser's answer is malformed" };
      }
    default:
      return { ok: false, failure: "error", message: message(body) };
  }
}

/** The value in the answer to a `store_get`: 0 for none, or 1 and the value. Throws a `ViewError` for anything else. */
export function readStored(body: Uint8Array): string | undefined {
  const r = new ByteReader(body);
  const present = r.uleb();
  if (present === 1) return r.text();
  r.end();
  if (present !== 0) throw new ViewError("bad_value", "a stored value is 0, or 1 and the value", { offset: 0 });
  return undefined;
}
