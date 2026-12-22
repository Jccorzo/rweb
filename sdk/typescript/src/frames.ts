// Frame streams at protocol major 2 (`docs/PROTOCOL.md`, section 4): the stream header, then
// frames in the order section 4.3 allows. This writer covers what a page without a guest
// module sends: a route header, at most one first frame, or a server error. It refuses,
// writing nothing, a frame a reader would refuse: out of order, over a limit, or with a
// capability bit no capability has.

import { FrameError } from "./errors.js";
import { CAPABILITY_BITS } from "./protocol.js";
import { ByteWriter, utf8Length } from "./wire.js";
import { zstdFrame, type ZstdMethod } from "./zstd.js";

/** The first bytes of every stream. */
export const MAGIC = new Uint8Array([0x52, 0x57, 0x45, 0x42]);
/** The protocol major this package writes. */
export const PROTOCOL_MAJOR = 2;
/** The largest payload of one frame, and the largest length it may declare. */
export const MAX_FRAME_BYTES = 16 << 20;
/** The longest route header target a reader takes. */
export const MAX_TARGET_BYTES = 4096;

/** Stream flags (`docs/PROTOCOL.md`, section 4.1). */
export const FLAGS = {
  /** A frame-only answer: route header and the page's frame, nothing else. */
  FRAME_ONLY: 1 << 4,
} as const;

/** Frame kinds this package writes (`docs/PROTOCOL.md`, section 4.2). */
export const KIND = {
  ROUTE_HEADER: 0x01,
  FIRST_FRAME_ZSTD: 0x42,
  SERVER_ERROR: 0x7f,
} as const;

/** Where a stream is: what may come next. */
type Phase = "route_header" | "first_frame" | "tail" | "failed";

/** A stream being written, one frame at a time, in order. */
export class FrameWriter {
  private readonly out = new ByteWriter(64);
  private phase: Phase = "route_header";

  /** Starts a stream: its header is written at once. `frameOnly` marks it a frame-only answer. */
  constructor(readonly frameOnly = false) {
    this.out.bytes(MAGIC).u8(PROTOCOL_MAJOR).u8(frameOnly ? FLAGS.FRAME_ONLY : 0);
  }

  private frame(kind: number, uncompressed: number, payload: Uint8Array): void {
    if (payload.length > MAX_FRAME_BYTES || uncompressed > MAX_FRAME_BYTES) {
      throw new FrameError("frame_too_large", `a frame of kind 0x${kind.toString(16)} would be ${Math.max(payload.length, uncompressed)} bytes, over the limit of ${MAX_FRAME_BYTES}`);
    }
    this.out.u8(kind).u32le(uncompressed).u32le(payload.length).bytes(payload);
  }

  private expect(phase: Phase, what: string): void {
    if (this.phase !== phase) throw new FrameError("out_of_order", `${what} cannot come ${this.phase === "failed" ? "after a server error" : this.phase === "tail" ? "after the first frame" : this.phase === "first_frame" ? "after the route header has been written" : "before the route header"}`);
  }

  /** The route header: the route pattern the request matched and the page's capability mask. */
  routeHeader(target: string, capabilities = 0): this {
    this.expect("route_header", "a route header");
    if (!target.isWellFormed()) throw new FrameError("invalid_utf8", "the route target holds a lone surrogate");
    const len = utf8Length(target);
    if (len > MAX_TARGET_BYTES) {
      throw new FrameError("target_too_long", `the route target is ${len} bytes, over the limit of ${MAX_TARGET_BYTES}`);
    }
    if (!Number.isInteger(capabilities) || capabilities < 0 || (capabilities & ~CAPABILITY_BITS) !== 0 || capabilities > 0xffff_ffff) {
      throw new FrameError("unknown_capability", `capability mask ${capabilities} has bits no capability has`);
    }
    const p = new ByteWriter(8 + len);
    p.u32le(len).bytes(new TextEncoder().encode(target)).u32le(capabilities);
    const payload = p.finish();
    this.frame(KIND.ROUTE_HEADER, payload.length, payload);
    this.phase = "first_frame";
    return this;
  }

  /** The page's first frame: the snapshot batch `snapshot`, as a zstd frame. */
  firstFrame(snapshot: Uint8Array, method: "auto" | ZstdMethod = "auto"): this {
    this.expect("first_frame", "a first frame");
    if (snapshot.length > MAX_FRAME_BYTES) {
      throw new FrameError("frame_too_large", `the first frame would be ${snapshot.length} bytes, over the limit of ${MAX_FRAME_BYTES}`);
    }
    const z = zstdFrame(snapshot, method);
    this.frame(KIND.FIRST_FRAME_ZSTD, snapshot.length, z.bytes);
    this.phase = "tail";
    return this;
  }

  /** A server error: an HTTP status and a message for the reader. Allowed anywhere but after another; nothing follows it. */
  serverError(status: number, message: string): this {
    if (this.phase === "failed") throw new FrameError("out_of_order", "a server error cannot come after a server error");
    if (!Number.isInteger(status) || status < 100 || status > 599) throw new FrameError("bad_status", `${status} is not an HTTP status`);
    if (!message.isWellFormed()) throw new FrameError("invalid_utf8", "the message holds a lone surrogate");
    const text = new TextEncoder().encode(message);
    const p = new ByteWriter(2 + text.length);
    p.u16le(status).bytes(text);
    const payload = p.finish();
    this.frame(KIND.SERVER_ERROR, payload.length, payload);
    this.phase = "failed";
    return this;
  }

  /** The stream's bytes. A stream without its route header (and not failed) is not one a reader takes. */
  finish(): Uint8Array {
    if (this.phase === "route_header") throw new FrameError("out_of_order", "a stream ends after its route header or a server error");
    return this.out.finish();
  }
}

/** A page's stream with `frame` (a snapshot batch) as its first frame, or none when its render failed. */
export function pageStream(target: string, capabilities: number, frame: Uint8Array | undefined, frameOnly: boolean, method: "auto" | ZstdMethod = "auto"): Uint8Array {
  const w = new FrameWriter(frameOnly).routeHeader(target, capabilities);
  if (frame !== undefined) w.firstFrame(frame, method);
  return w.finish();
}

/** A stream that holds only a server error. */
export function errorStream(status: number, message: string): Uint8Array {
  return new FrameWriter(false).serverError(status, message).finish();
}
