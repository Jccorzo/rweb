// Events (`docs/VIEW.md`, section 2): what the user did, as the reader of a page's view reports
// it. This module reads the bytes, all of them hostile: every length and number is checked
// before anything is made of it, and what is wrong is a `ViewError` with its offset. What an
// event may do to a page is not decided here (`live.ts`).

import { ViewError } from "./errors.js";
import { DEFAULT_LIMITS, type Limits } from "./limits.js";
import { skippable } from "./ops.js";
import { EVENTS, type EventName } from "./vocab.js";
import { ByteReader } from "./wire.js";

/**
 * A control's state: whether a checkbox or switch is on, the text of a text input, or the
 * `value` of the option chosen in a radio group or select (`undefined` when none is).
 */
export type ControlState = boolean | { readonly text: string } | { readonly chosen: string | undefined };

/** One control in a submit. */
export interface SubmitField {
  readonly node: number;
  readonly name: string;
  readonly edits: number;
  readonly state: ControlState;
}

/** An event, with the node it is about. */
export type ViewEvent =
  | { readonly event: "click"; readonly node: number }
  | { readonly event: "value"; readonly node: number; readonly edits: number; readonly value: string }
  | { readonly event: "change"; readonly node: number; readonly edits: number; readonly state: ControlState }
  | { readonly event: "submit"; readonly node: number; readonly fields: readonly SubmitField[] }
  /** List `node` needs its rows from `first` to `last`, both included. */
  | { readonly event: "viewport"; readonly node: number; readonly first: number; readonly last: number }
  /** One this vocabulary does not have, which may be ignored. */
  | { readonly event: "unknown"; readonly tag: number; readonly node: number; readonly rest: Uint8Array };

/** An event and how many bytes its record takes. */
export interface ReadEvent {
  readonly event: ViewEvent;
  readonly bytes: number;
}

type Reads<E extends EventName> = (r: ByteReader, node: number, limits: Limits) => Extract<ViewEvent, { event: E }>;

/** How each event's payload is read after its node id. An event added to the vocabulary is read here. */
const READERS: { readonly [E in EventName]: Reads<E> } = {
  click: (_, node) => ({ event: "click", node }),
  value: (r, node, limits) => ({ event: "value", node, edits: r.uleb(), value: inputText(r, limits) }),
  change: (r, node, limits) => ({ event: "change", node, edits: r.uleb(), state: controlState(r, limits) }),
  submit: (r, node, limits) => {
    const at = r.offset;
    const count = r.uleb();
    if (count > limits.maxFormControls) {
      throw new ViewError("too_many_controls", `a submit of ${count} controls, over the limit of ${limits.maxFormControls}`, { offset: at });
    }
    const fields: SubmitField[] = [];
    for (let i = 0; i < count; i++) {
      fields.push({ node: nodeId(r), name: valueText(r.sized(), limits), edits: r.uleb(), state: controlState(r, limits) });
    }
    return { event: "submit", node, fields };
  },
  viewport: (r, node, limits) => {
    const at = r.offset;
    const first = r.uleb();
    const last = r.uleb();
    if (last < first) throw new ViewError("bad_range", `a range of rows from ${first} to ${last}`, { offset: at });
    if (last - first >= limits.maxListRows) {
      throw new ViewError("too_many_rows", `a range of ${last - first + 1} rows, over the limit of ${limits.maxListRows}`, { offset: at });
    }
    return { event: "viewport", node, first, last };
  },
};

const NAME_BY_TAG = new Map<number, EventName>((Object.keys(EVENTS) as EventName[]).map((name) => [EVENTS[name].tag, name]));

function nodeId(r: ByteReader): number {
  const at = r.offset;
  const id = r.uleb();
  if (id === 0) throw new ViewError("zero_id", "a node id is never 0", { offset: at });
  return id;
}

/** The rest of `r` as the text of a text input. */
function inputText(r: ByteReader, limits: Limits): string {
  if (r.left > limits.maxInputBytes) {
    throw new ViewError("input_too_long", `a text input's text of ${r.left} bytes, over the limit of ${limits.maxInputBytes}`, { offset: r.offset });
  }
  return r.text();
}

/** The rest of `r` as a string value: a name, an option's value. */
function valueText(r: ByteReader, limits: Limits): string {
  if (r.left > limits.maxValueBytes) {
    throw new ViewError("value_too_long", `a string of ${r.left} bytes, over the limit of ${limits.maxValueBytes}`, { offset: r.offset });
  }
  return r.text();
}

function controlState(r: ByteReader, limits: Limits): ControlState {
  const at = r.offset;
  const state = r.u8();
  switch (state) {
    case 0:
      return false;
    case 1:
      return true;
    case 2:
      return { text: inputText(r.sized(), limits) };
    case 3:
      return { chosen: valueText(r.sized(), limits) };
    case 4:
      return { chosen: undefined };
    default:
      throw new ViewError("bad_state", `${state} is no state of a control`, { offset: at });
  }
}

/** Reads the events in `r`, to its end. One of an unknown odd tag is kept as unknown; everything else that is not exactly an event is refused. */
export function readEvents(r: ByteReader, limits: Limits = DEFAULT_LIMITS): ReadEvent[] {
  if (r.left > limits.maxBatchBytes) {
    throw new ViewError("batch_too_large", `${r.left} bytes of events, over the limit of ${limits.maxBatchBytes}`, { offset: r.offset });
  }
  const out: ReadEvent[] = [];
  while (r.left > 0) {
    const at = r.offset;
    if (out.length >= limits.maxOps) throw new ViewError("too_many_ops", `more than ${limits.maxOps} events`, { offset: at });
    const tag = r.uleb();
    const name = NAME_BY_TAG.get(tag);
    if (name === undefined && !skippable(tag)) throw new ViewError("unknown_record", `event tag ${tag} may not be skipped`, { offset: at });
    const payload = r.sized();
    if (name === "submit" && payload.left > limits.maxSubmitBytes) {
      throw new ViewError("submit_too_large", `a submit of ${payload.left} bytes, over the limit of ${limits.maxSubmitBytes}`, { offset: at });
    }
    const node = nodeId(payload);
    const event: ViewEvent = name === undefined ? { event: "unknown", tag, node, rest: payload.rest() } : READERS[name](payload, node, limits);
    payload.end();
    out.push({ event, bytes: r.offset - at });
  }
  return out;
}

/** Reads a sequence of events (`docs/VIEW.md`, section 2). */
export function decodeEvents(bytes: Uint8Array, limits: Limits = DEFAULT_LIMITS): ViewEvent[] {
  return readEvents(new ByteReader(bytes), limits).map((e) => e.event);
}
