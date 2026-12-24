// A client of a live page for tests: it reads what comes down as a browser does, keeps the
// tree, and sends events by the keys of nodes. What it sends goes through `site.answer`, or
// over HTTP, as the test gives it.

import assert from "node:assert/strict";

import type { ControlState } from "../src/events.js";
import { DEFAULT_LIMITS } from "../src/limits.js";
import type { Op, PropEntry } from "../src/ops.js";
import type { Answer, SiteRequest } from "../src/request.js";
import type { Site } from "../src/site.js";
import { Template, type PropSlot, type TemplateNode } from "../src/template.js";
import { controlOf, propOfTag, Tree } from "../src/tree.js";
import { decodeValue, type HoleValue } from "../src/values.js";
import { EVENTS, OPERATIONS, PROPERTIES } from "../src/vocab.js";
import { ByteReader, ByteWriter, concat, utf8 } from "../src/wire.js";

/** A property with these bytes: as its value, where this vocabulary has one. */
function entry(tag: number, raw: Uint8Array): PropEntry {
  const prop = propOfTag(tag);
  const read = prop === undefined ? undefined : decodeValue(prop, raw, DEFAULT_LIMITS);
  return read !== undefined && "value" in read && read.value !== undefined ? { tag, value: read.value } : { tag, raw };
}

/** A node of a template, from its bytes: what is not a hole's number is 0 and the value itself. */
function node(r: ByteReader): TemplateNode {
  const [depth, element, fallback] = [r.uleb(), r.uleb(), r.uleb()];
  const props: PropSlot[] = [];
  let text: TemplateNode["text"];
  while (r.left > 0) {
    const [tag, hole] = [r.uleb(), r.uleb()];
    if (tag === 0) text = hole === 0 ? r.sized().text() : { hole };
    else props.push(hole === 0 ? entry(tag, r.sized().rest()) : { tag, hole });
  }
  return { depth, element, fallback, text, props };
}

/** One value of a use: its type's byte, then its own bytes. */
function hole(r: ByteReader): HoleValue {
  const bytes = (n: number) => Uint8Array.from({ length: n }, () => r.u8());
  switch (r.u8()) {
    case 1:
      return { type: "bool", value: r.u8() === 1 };
    case 2:
      return { type: "length", unit: r.u8(), value: new DataView(bytes(4).buffer).getFloat32(0, true) };
    case 3:
      return { type: "color", rgba: new DataView(bytes(4).buffer).getUint32(0) };
    case 4:
      return { type: "string", value: r.sized().text() };
    case 5:
      return { type: "url", value: r.sized().text() };
    case 6:
      return { type: "enum", value: r.uleb() };
    case 7:
      return { type: "count", value: r.uleb() };
    default:
      throw new Error("not a type of value");
  }
}

/** Reads a batch. Every record must be an operation this vocabulary has. */
export function decodeOps(bytes: Uint8Array): Op[] {
  const byTag = new Map(Object.entries(OPERATIONS).map(([name, o]) => [o.tag as number, name]));
  const r = new ByteReader(bytes);
  const ops: Op[] = [];
  while (r.left > 0) {
    const op = byTag.get(r.uleb());
    const p = r.sized();
    switch (op) {
      case "create":
        ops.push({ op, id: p.uleb(), element: p.uleb(), fallback: p.uleb() });
        break;
      case "set": {
        const id = p.uleb();
        const props = [];
        while (p.left > 0) props.push(entry(p.uleb(), p.sized().rest()));
        ops.push({ op, id, props });
        break;
      }
      case "clear": {
        const id = p.uleb();
        const tags = [];
        while (p.left > 0) tags.push(p.uleb());
        ops.push({ op, id, tags });
        break;
      }
      case "text":
        ops.push({ op, id: p.uleb(), text: p.text() });
        break;
      case "insert":
        ops.push({ op, parent: p.uleb(), index: p.uleb(), child: p.uleb() });
        break;
      case "remove":
      case "root":
        ops.push({ op, id: p.uleb() });
        break;
      case "template": {
        const [id, holes] = [p.uleb(), p.uleb()];
        const nodes = [];
        while (p.left > 0) nodes.push(node(p.sized()));
        const template = new Template(nodes);
        assert.equal(template.holes.length, holes);
        ops.push({ op, id, template });
        break;
      }
      case "use_template": {
        const [template, first, parent] = [p.uleb(), p.uleb(), p.uleb()];
        const attach = parent === 0 ? "root" : { parent, index: p.uleb() };
        const values = [];
        while (p.left > 0) values.push(hole(p));
        ops.push({ op, template, first, attach, values });
        break;
      }
      default:
        throw new Error("not an operation");
    }
    p.end();
  }
  return ops;
}

/** A request the page made of its browser. */
export interface Asked {
  readonly number: number;
  readonly command: number;
  readonly payload: Uint8Array;
}

/** One output: at most one batch, then requests, then log lines, as the contract orders them. */
export interface Output {
  readonly batch: { readonly kind: "snapshot" | "patch"; readonly ops: Op[] } | undefined;
  readonly requests: readonly Asked[];
  readonly logs: readonly string[];
}

export function decodeOutput(r: ByteReader): Output {
  let batch: Output["batch"];
  const requests: Asked[] = [];
  const logs: string[] = [];
  let stage = 0;
  while (r.left > 0) {
    const tag = r.uleb();
    const p = r.sized();
    const at = tag === 2 || tag === 4 ? 1 : tag === 6 ? 2 : tag === 1 ? 3 : -1;
    assert.ok(at >= stage && !(at === 1 && stage === 1), `record ${tag} out of its place in an output`);
    stage = at;
    if (at === 1) batch = { kind: tag === 2 ? "snapshot" : "patch", ops: decodeOps(p.rest()) };
    else if (at === 2) requests.push({ number: p.uleb(), command: p.uleb(), payload: p.rest() });
    else {
      assert.equal(p.uleb(), 0);
      logs.push(p.text());
    }
  }
  return { batch, requests, logs };
}

/** How an answer ended: `quiet`, `busy`, or why the page is gone; `cut` when it does not say. */
export type End = "quiet" | "busy" | "cut" | { readonly why: number; readonly message: string };

/** Reads an answer's records. `watching`: the page draws by itself when something changes. */
export function decodeAnswer(bytes: Uint8Array): { outputs: Output[]; watching: boolean; end: End } {
  const r = new ByteReader(bytes);
  const outputs: Output[] = [];
  let watching = false;
  let end: End = "cut";
  while (r.left > 0) {
    assert.equal(end, "cut", "nothing follows an answer's last record");
    const tag = r.uleb();
    const p = r.sized();
    assert.ok(!watching || tag === 4, "`watching` is just before the end");
    if (tag === 2) outputs.push(decodeOutput(p));
    else if (tag === 5) {
      watching = true;
      p.end();
    } else if (tag === 4) {
      end = p.uleb() === 0 ? "quiet" : "busy";
      p.end();
    } else {
      assert.equal(tag, 6);
      end = { why: p.uleb(), message: p.text() };
    }
  }
  return { outputs, watching, end };
}

/** The frames of a stream, raw zstd frames opened: each kind with its payload. */
export function decodeStream(bytes: Uint8Array): { flags: number; frames: { kind: number; payload: Uint8Array }[] } {
  const at = (i: number, n: number) => {
    assert.ok(i + n <= bytes.length, "the stream is cut short");
    return bytes.subarray(i, i + n);
  };
  const u32 = (i: number) => new DataView(at(i, 4).slice().buffer).getUint32(0, true);
  assert.deepEqual([...at(0, 5)], [0x52, 0x57, 0x45, 0x42, 2]);
  const frames = [];
  for (let i = 6; i < bytes.length; ) {
    const kind = bytes[i]!;
    const raw = u32(i + 1);
    const wire = u32(i + 5);
    const payload = at(i + 9, wire);
    frames.push({ kind, payload: (kind >= 0x42 && kind <= 0x45) || kind === 0x4a || kind === 0x4d ? openRaw(payload, raw) : payload });
    i += 9 + wire;
  }
  return { flags: bytes[5]!, frames };
}

/** The content of a zstd frame of raw blocks, `size` bytes of it. */
function openRaw(z: Uint8Array, size: number): Uint8Array {
  const out: Uint8Array[] = [];
  // Magic, descriptor, then the content's size in 1, 2, 4 or 8 bytes (single segment).
  let i = 5 + [1, 2, 4, 8][z[4]! >> 6]!;
  for (let last = false; !last; ) {
    const h = z[i]! | (z[i + 1]! << 8) | (z[i + 2]! << 16);
    last = (h & 1) === 1;
    assert.equal((h >> 1) & 3, 0, "a raw block");
    out.push(z.subarray(i + 3, i + 3 + (h >> 3)));
    i += 3 + (h >> 3);
  }
  const all = concat(out);
  assert.equal(all.length, size);
  return all;
}

export function record(tag: number, payload: Uint8Array): Uint8Array {
  return new ByteWriter().uleb(tag).uleb(payload.length).bytes(payload).finish();
}

function stateBytes(s: ControlState): Uint8Array {
  if (typeof s === "boolean") return Uint8Array.of(s ? 1 : 0);
  if ("text" in s) return new ByteWriter().u8(2).uleb(utf8(s.text).length).bytes(utf8(s.text)).finish();
  if (s.chosen === undefined) return Uint8Array.of(4);
  return new ByteWriter().u8(3).uleb(utf8(s.chosen).length).bytes(utf8(s.chosen)).finish();
}

/** Events, as the payload of one record. */
export const event = {
  click: (node: number) => record(EVENTS.click.tag, new ByteWriter().uleb(node).finish()),
  value: (node: number, edits: number, text: string) => record(EVENTS.value.tag, new ByteWriter().uleb(node).uleb(edits).bytes(utf8(text)).finish()),
  change: (node: number, edits: number, state: ControlState) => record(EVENTS.change.tag, new ByteWriter().uleb(node).uleb(edits).bytes(stateBytes(state)).finish()),
  submit: (node: number, fields: { node: number; name: string; edits: number; state: ControlState }[]) => {
    const w = new ByteWriter().uleb(node).uleb(fields.length);
    for (const f of fields) w.uleb(f.node).uleb(utf8(f.name).length).bytes(utf8(f.name)).uleb(f.edits).bytes(stateBytes(f.state));
    return record(EVENTS.submit.tag, w.finish());
  },
  viewport: (node: number, first: number, last: number) => record(EVENTS.viewport.tag, new ByteWriter().uleb(node).uleb(first).uleb(last).finish()),
  timer: (timer: number) => record(EVENTS.timer.tag, new ByteWriter().uleb(timer).finish()),
};

/** An `events` record. */
export function events(...all: Uint8Array[]): Uint8Array {
  return record(4, concat(all));
}

/** A `response` record. */
export function response(request: number, outcome: number, body: Uint8Array = new Uint8Array()): Uint8Array {
  return record(6, new ByteWriter().uleb(request).uleb(outcome).bytes(body).finish());
}

export const RESYNC = record(8, new Uint8Array());

/** Sends a request and gives its answer, whole. */
export type Send = (req: { method: string; path: string; headers: Record<string, string>; body?: Uint8Array }) => Promise<{ status: number; headers: Record<string, string>; body: Uint8Array }>;

/** An answer's body, to its end. */
export async function concatAnswer(a: Answer): Promise<Uint8Array> {
  if (a.stream === undefined) return a.body;
  const parts: Uint8Array[] = [];
  for (let p = await a.stream.next(); p !== undefined; p = await a.stream.next()) parts.push(p);
  return concat(parts);
}

/** A request as a site reads it, its body bounded as a server bounds it. */
export function siteRequest(req: Parameters<Send>[0]): SiteRequest {
  const body = req.body ?? new Uint8Array();
  return { method: req.method, path: req.path, headers: new Map(Object.entries(req.headers).map(([k, v]) => [k, [v]])), body: async (limit) => (body.length > limit ? "too_large" : body) };
}

/** Sends to `site` without HTTP. */
export function direct(site: Site): Send {
  return async (req) => {
    const a = await site.answer(siteRequest(req));
    return { status: a.status, headers: Object.fromEntries(a.headers), body: await concatAnswer(a) };
  };
}

export const HOST = "shop.test:8080";
export const ORIGIN = `http://${HOST}`;

/** One page, open in a client. */
export class Client {
  readonly tree = new Tree();
  /** What the user left each control in, with its edit count: what the browser owns. */
  readonly controls = new Map<number, { edits: number; state: ControlState }>();
  readonly requests: Asked[] = [];
  readonly logs: string[] = [];
  /** The kinds of the batches that came, in order. */
  readonly batches: string[] = [];
  seq = 0;
  /** Outputs applied since events request `seq`. */
  taken = 0;
  token = "";
  busy = false;
  /** What the last answer said. */
  watching = false;

  constructor(
    readonly send: Send,
    readonly headers: Record<string, string> = {},
  ) {}

  /** Loads `path`: the page's first frame, and its token when it has one. */
  async load(path: string): Promise<this> {
    const a = await this.send({ method: "GET", path, headers: { host: HOST, accept: "application/x-rweb-frame", ...this.headers } });
    assert.equal(a.status, 200);
    // It names a page that is this client's alone.
    assert.equal(a.headers["cache-control"], "no-store");
    const { frames } = decodeStream(a.body);
    assert.deepEqual(frames.map((f) => f.kind), [0x01, 0x42, 0x46], "a live page's stream");
    this.tree.applySnapshot(decodeOps(frames[1]!.payload));
    const p = frames[2]!.payload;
    this.token = new TextDecoder().decode(p.subarray(4, 4 + p[0]!));
    this.busy = p[p.length - 1] === 1;
    return this;
  }

  /** The headers of events request `seq`. */
  eventHeaders(seq: number, more: Record<string, string> = {}): Record<string, string> {
    return { host: HOST, origin: ORIGIN, "content-type": "application/x-rweb-input", "x-rweb-page": this.token, "x-rweb-seq": String(seq), ...this.headers, ...more };
  }

  request(seq: number, body: Uint8Array = new Uint8Array(), more: Record<string, string> = {}): Parameters<Send>[0] {
    return { method: "POST", path: "/_rweb/page", headers: this.eventHeaders(seq, more), body };
  }

  /** Whether it held a request since its last events request, which the next one then says. */
  #held = false;

  /** A held request from where the client is. */
  holdRequest(more: Record<string, string> = {}): Parameters<Send>[0] {
    this.#held = true;
    const headers = { host: HOST, origin: ORIGIN, "x-rweb-page": this.token, "x-rweb-wait": String(this.seq), "x-rweb-taken": String(this.taken), ...this.headers, ...more };
    return { method: "POST", path: "/_rweb/page", headers };
  }

  /** Takes in an answer's bytes. */
  take(bytes: Uint8Array): End {
    const { outputs, watching, end } = decodeAnswer(bytes);
    this.watching = watching;
    for (const o of outputs) {
      this.taken += 1;
      if (o.batch !== undefined) {
        this.batches.push(o.batch.kind);
        if (o.batch.kind === "snapshot") this.tree.applySnapshot(o.batch.ops);
        else this.tree.applyPatch(o.batch.ops);
      }
      this.requests.push(...o.requests);
      this.logs.push(...o.logs);
    }
    return end;
  }

  /** Sends the next events request and takes its answer in. */
  async post(...records: Uint8Array[]): Promise<End> {
    this.seq += 1;
    const request = this.request(this.seq, concat(records), this.#held ? { "x-rweb-taken": String(this.taken) } : {});
    this.#held = false;
    this.taken = 0;
    const a = await this.send(request);
    assert.equal(a.status, 200, new TextDecoder().decode(a.body));
    assert.equal(a.headers["content-type"], "application/x-rweb-output");
    assert.equal(a.headers["cache-control"], "no-store");
    return this.take(a.body);
  }

  /** The id of the node with key `key`. */
  id(key: string): number {
    const found = this.find(key);
    assert.ok(found !== undefined, `no node with key ${key}`);
    return found;
  }

  find(key: string): number | undefined {
    const walk = (id: number): number | undefined => {
      const n = this.tree.get(id)!;
      const k = n.props.get(PROPERTIES.key.tag);
      if (k?.type === "string" && k.value === key) return id;
      for (const c of n.children ?? []) {
        const f = walk(c);
        if (f !== undefined) return f;
      }
      return undefined;
    };
    return walk(this.tree.root);
  }

  /** All the text under the node with key `key`. */
  text(key: string): string {
    const walk = (id: number): string => {
      const n = this.tree.get(id)!;
      return n.text ?? (n.children ?? []).map(walk).join("");
    };
    return walk(this.id(key));
  }

  click(key: string): Promise<End> {
    return this.post(events(event.click(this.id(key))));
  }

  /** The user edits a control: one more edit. */
  edit(key: string, state: ControlState): { edits: number; state: ControlState } {
    const id = this.id(key);
    const c = { edits: (this.controls.get(id)?.edits ?? 0) + 1, state };
    this.controls.set(id, c);
    return c;
  }

  /** The event of a submit of form `key`: every named control under it, as the user left it. */
  submitEvent(key: string): Uint8Array {
    const form = this.id(key);
    const fields: { node: number; name: string; edits: number; state: ControlState }[] = [];
    const walk = (id: number): void => {
      const n = this.tree.get(id)!;
      const name = n.props.get(PROPERTIES.name.tag);
      const kind = controlOf(n.kind.element);
      if (kind !== undefined && name?.type === "string") {
        const c = this.controls.get(id);
        const checked = n.props.get(PROPERTIES.checked.tag);
        const chosen = n.props.get(PROPERTIES.value.tag);
        const drawn: ControlState = kind === "text" ? { text: n.text ?? "" } : kind === "check" ? checked?.type === "bool" && checked.value : { chosen: chosen?.type === "string" ? chosen.value : undefined };
        fields.push({ node: id, name: name.value, edits: c?.edits ?? 0, state: c?.state ?? drawn });
      }
      for (const child of n.children ?? []) walk(child);
    };
    walk(form);
    return event.submit(form, fields);
  }
}
