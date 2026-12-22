// What a page's logic exchanges with the browser: events, input and output records, read and
// written against the shared vectors, and the limits and refusals of the reading side, each with
// the byte it is about.

import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { test } from "node:test";

import { InputError, ViewError } from "../src/errors.js";
import { decodeEvents, type ViewEvent } from "../src/events.js";
import { DEFAULT_LIMITS } from "../src/limits.js";
import { batchRecord, endedRecord, endRecord, logRecord, outputRecord, readInput, readOutcome, readStored, requestRecord, type Command } from "../src/records.js";
import { ByteWriter, fromHex, toHex, utf8 } from "../src/wire.js";
import { VECTORS } from "./paths.js";

/** The bytes of a vector's hex. */
function hex(text: string): Uint8Array {
  const bytes = fromHex(text);
  assert.ok(bytes !== undefined, `not hex: ${text}`);
  return bytes;
}

const vectors = (file: string) => JSON.parse(fs.readFileSync(path.join(VECTORS, file), "utf8"));

/** A vector's event as this package gives it. */
function wanted(v: any): ViewEvent {
  const state = (s: any) => (typeof s === "object" && "chosen" in s ? { chosen: s.chosen ?? undefined } : s);
  if (v.event.startsWith("?")) return { event: "unknown", tag: Number(v.event.slice(1)), node: v.node, rest: hex(v.rest) };
  switch (v.event) {
    case "click":
      return { event: "click", node: v.node };
    case "value":
      return { event: "value", node: v.node, edits: v.edits, value: v.value };
    case "change":
      return { event: "change", node: v.node, edits: v.edits, state: state(v.state) };
    case "submit":
      return { event: "submit", node: v.node, fields: v.fields.map((f: any) => ({ ...f, state: state(f.state) })) };
    case "viewport":
      return { event: "viewport", node: v.node, first: v.first, last: v.last };
    default:
      throw new Error(`the test does not know event ${v.event}`);
  }
}

for (const file of ["05-events.json", "08-control-events.json", "12-viewport-events.json"]) {
  test(`vectors: ${file}`, () => {
    const { events } = vectors(file);
    assert.ok(events.length > 0);
    for (const v of events) assert.deepEqual(decodeEvents(hex(v.bytes)), [wanted(v)], v.bytes);
    assert.deepEqual(decodeEvents(hex(events.map((v: any) => v.bytes).join(""))), events.map(wanted));
  });
}

/** An event's record. */
function event(tag: number, payload: number[]): Uint8Array {
  return new ByteWriter().uleb(tag).uleb(payload.length).bytes(Uint8Array.from(payload)).finish();
}

test("an event that is not exactly one is refused, with its code and where", () => {
  const small = { ...DEFAULT_LIMITS, maxInputBytes: 4, maxValueBytes: 3, maxFormControls: 1, maxListRows: 3, maxOps: 2, maxSubmitBytes: 12, maxBatchBytes: 40 };
  const cases: [string, Uint8Array, string, number][] = [
    ["no payload", event(1, []), "unexpected_end", 2],
    ["a click with more after its node", event(1, [2, 9]), "trailing_bytes", 3],
    ["node 0", event(1, [0]), "zero_id", 2],
    ["a payload longer than what is there", Uint8Array.of(1, 5, 2), "length_past_end", 1],
    ["an integer with a needless byte", event(1, [0x82, 0]), "overlong_integer", 2],
    ["an event that may not be skipped", event(2, [1]), "unknown_record", 0],
    ["a text over the limit", event(3, [3, 1, 97, 97, 97, 97, 97]), "input_too_long", 4],
    ["a text that is not UTF-8", event(3, [3, 1, 0xff]), "invalid_utf8", 4],
    ["a state there is none of", event(5, [3, 1, 5]), "bad_state", 4],
    ["an option over the limit", event(5, [3, 1, 3, 4, 97, 97, 97, 97]), "value_too_long", 6],
    ["a field with node 0", event(7, [1, 1, 0]), "zero_id", 4],
    ["more fields than a form has", event(7, [1, 2]), "too_many_controls", 3],
    ["fewer fields than it says", event(7, [1, 1]), "unexpected_end", 4],
    ["a submit over the limit", event(7, new Array(13).fill(1)), "submit_too_large", 0],
    ["rows from a later to an earlier", event(17, [3, 7, 6]), "bad_range", 3],
    ["more rows than the limit", event(17, [3, 7, 10]), "too_many_rows", 3],
    ["rows with no last", event(17, [3, 7]), "unexpected_end", 4],
    ["rows with more after them", event(17, [3, 7, 8, 9]), "trailing_bytes", 5],
    ["more events than the limit", Uint8Array.of(1, 1, 2, 1, 1, 2, 1, 1, 2), "too_many_ops", 6],
    ["more bytes than the limit", event(9, new Array(40).fill(1)), "batch_too_large", 0],
  ];
  for (const [name, bytes, code, offset] of cases) {
    assert.throws(
      () => decodeEvents(bytes, small),
      (e: unknown) => {
        assert.ok(e instanceof ViewError, `${name}: ${e}`);
        assert.deepEqual([e.code, e.offset], [code, offset], `${name}: ${e.message}`);
        return true;
      },
      name,
    );
  }
});

test("no bytes a client can send make the reader fail in another way", () => {
  // Every cut and every changed byte of real input is read or refused, typed.
  const all = [...vectors("05-events.json").events, ...vectors("08-control-events.json").events, ...vectors("12-viewport-events.json").events].map((v: any) => v.bytes).join("");
  const events = hex(all);
  const body = new ByteWriter().uleb(4).uleb(events.length).bytes(events).bytes(hex("060803000168656c6c6f0800")).finish();
  assert.ok(readInput(body).length > 0);
  const tryIt = (b: Uint8Array) => {
    try {
      readInput(b);
    } catch (e) {
      assert.ok(e instanceof InputError, String(e));
      assert.ok(e.offset <= b.length);
    }
  };
  for (let i = 0; i < body.length; i++) {
    tryIt(body.subarray(0, i));
    for (const flip of [1, 0x7f, 0x80, 0xff]) {
      const b = body.slice();
      b[i]! ^= flip;
      tryIt(b);
    }
  }
});

test("vectors: 06-guest.json, what comes up", () => {
  const { inputs, responses } = vectors("06-guest.json");
  const input = (name: string) => hex(inputs.find((i: any) => i.name === name).bytes);
  assert.deepEqual(readInput(new Uint8Array()), []);
  assert.deepEqual(readInput(input("a click")), [{ input: "event", event: { event: "click", node: 4 }, bytes: 3 }]);
  assert.deepEqual(readInput(input("resync")), [{ input: "resync" }]);
  assert.deepEqual(readInput(input("an unknown skippable record")), []);
  for (const start of ["start", "start with only the contract level and a route"]) {
    assert.throws(() => readInput(input(start)), { name: "InputError", code: "start_record", offset: 0 });
  }
  for (const r of responses) {
    const [item, ...more] = readInput(hex(r.bytes));
    assert.equal(more.length, 0);
    assert.ok(item?.input === "response", r.name);
    assert.equal(item.request, r.request, r.name);
    assert.equal(toHex(item.body), r.body, r.name);
    const o = readOutcome(item.outcome, item.body);
    if (r.outcome === "ok") assert.deepEqual(o, { ok: true, body: item.body }, r.name);
    else assert.ok(!o.ok && o.failure === r.outcome, r.name);
  }
  const status = readInput(hex(responses.find((r: any) => r.outcome === "status").bytes))[0];
  assert.ok(status?.input === "response");
  assert.deepEqual(readOutcome(status.outcome, status.body), { ok: false, failure: "status", message: "there is no order 99", status: 404 });
});

test("the whole of an input is refused for a part that is wrong, with its offset in the body", () => {
  const click = "0403010104";
  const cases: [string, string, string, number][] = [
    ["a record that may not be skipped", `${click}0a00`, "unknown_record", 5],
    ["a resync that says something", `${click}080101`, "trailing_bytes", 7],
    ["a start among others", `${click}0200`, "start_record", 5],
    ["a bad event after a good one", `${click}0403010100`, "zero_id", 9],
    ["a response without its outcome", "060101", "unexpected_end", 3],
  ];
  for (const [name, body, code, offset] of cases) {
    assert.throws(() => readInput(hex(body)), { name: "InputError", code, offset }, name);
  }
  const two = hex(`${click}${click}`);
  assert.equal(readInput(two, DEFAULT_LIMITS, 2).length, 2);
  assert.throws(() => readInput(two, DEFAULT_LIMITS, 1), { name: "InputError", code: "too_many_ops", offset: 7 });
});

test("vectors: 06-guest.json, what goes down", () => {
  const { requests, logs, output } = vectors("06-guest.json");
  const offered: Record<string, (v: any) => Command> = {
    navigate: (v) => ({ command: "navigate", target: v.target }),
    store_get: (v) => ({ command: "store_get", key: v.key }),
    store_set: (v) => ({ command: "store_set", key: v.key, value: v.value }),
    store_remove: (v) => ({ command: "store_remove", key: v.key }),
  };
  let seen = 0;
  for (const v of requests) {
    const make = offered[v.command];
    if (make === undefined) continue;
    seen += 1;
    assert.equal(toHex(requestRecord(v.number, make(v))), v.bytes, v.command);
  }
  assert.equal(seen, Object.keys(offered).length);
  assert.equal(toHex(logRecord(logs[0].text)), logs[0].bytes);
  const batch = hex("0203010200");
  assert.equal(toHex(batchRecord("snapshot", batch)) + toHex(requestRecord(5, { command: "navigate", target: "/orders" })), output.bytes);
});

test("a log line is cut to what a browser keeps, between characters", () => {
  const line = logRecord("é".repeat(5000));
  // Its tag, its length (two bytes), its kind.
  const text = new TextDecoder("utf-8", { fatal: true }).decode(line.subarray(4));
  assert.ok(line.length - 4 <= 4096);
  assert.match(text, /^é+…$/);
});

test("the records of an answer", () => {
  assert.equal(toHex(outputRecord([Uint8Array.of(1, 2), Uint8Array.of(3)])), "0203010203");
  assert.equal(toHex(endRecord("quiet")), "040100");
  assert.equal(toHex(endRecord("busy")), "040101");
  assert.equal(toHex(endedRecord("refused", "no")), "0603016e6f");
  assert.deepEqual([...endedRecord("evicted", "")], [6, 1, 3]);
});

test("vectors: 09-answers.json, what a server writes", () => {
  let written = 0;
  for (const v of vectors("09-answers.json").answers) {
    if (v.skipped !== undefined) continue;
    const end = typeof v.end === "string" ? endRecord(v.end) : endedRecord((["failed", "refused", "broken", "evicted"] as const)[v.end.kind as 0 | 1 | 2 | 3], v.end.message);
    assert.equal(v.outputs.map((o: string) => toHex(outputRecord([hex(o)]))).join("") + toHex(end), v.bytes, v.name);
    written += 1;
  }
  assert.ok(written > 0);
});

test("a stored value is none, or one", () => {
  assert.equal(readStored(Uint8Array.of(0)), undefined);
  assert.equal(readStored(Uint8Array.of(1)), "");
  assert.equal(readStored(Uint8Array.of(1, ...utf8("hello"))), "hello");
  for (const bad of [[], [0, 1], [2], [1, 0xff]]) assert.throws(() => readStored(Uint8Array.from(bad)), ViewError);
});
