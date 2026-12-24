// Frame streams at protocol major 2 (`docs/PROTOCOL.md`, section 4): the stream header, then
// frames in the order section 4.3 allows. This writer covers what a page without a guest
// module sends: a route header, at most one first frame (compressed, or plain for a client that
// asked for that: section 4.11), the token of a page whose logic runs on its server, the parts of
// a page that is read (section 4.12), the scene of a 3D page in its written form (section 4.9), or
// a server error. It refuses, writing nothing, a frame a reader would refuse: out of order, over a
// limit, or with a capability bit no capability has.

import { FrameError } from "./errors.js";
import { CAPABILITY_BITS, isToken } from "./protocol.js";
import { SCENE_LIMITS } from "./scene.js";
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
  /** A page that is data: it has no logic, and nothing of it runs. */
  PAGE_DATA: 1 << 5,
} as const;

/** Frame kinds this package writes (`docs/PROTOCOL.md`, section 4.2). */
export const KIND = {
  ROUTE_HEADER: 0x01,
  FIRST_FRAME_ZSTD: 0x42,
  SERVER_PAGE: 0x46,
  FIRST_FRAME: 0x47,
  CONTENT_ZSTD: 0x4a,
  CONTENT: 0x4b,
  CONTENT_END: 0x4c,
  SCENE_DESC_ZSTD: 0x4d,
  SCENE_DESC: 0x4e,
  SERVER_ERROR: 0x7f,
} as const;

/** How a frame with a view batch, or a scene, goes: plain, or as a zstd frame made in one of the ways [`zstdFrame`] knows. */
export type FrameForm = "plain" | "auto" | ZstdMethod;

/** Where a stream is: what may come next. */
type Phase = "route_header" | "first_frame" | "data" | "growing" | "begun" | "framed" | "tail" | "failed";

/** What a frame out of its place is told of each phase. */
const CANNOT: Readonly<Record<Phase, string>> = {
  route_header: "before the route header",
  first_frame: "right after the route header",
  data: "right after the route header of a page that is data",
  growing: "after some of a page's content",
  begun: "after the first content of a frame-only answer",
  framed: "after the first frame",
  tail: "after the stream's last frame",
  failed: "after a server error",
};

/** A stream being written, one frame at a time, in order. */
export class FrameWriter {
  private out = new ByteWriter(64);
  private phase: Phase = "route_header";

  /** Starts a stream: its header is written at once. `frameOnly` marks it a frame-only answer, whatever its page; `pageData` the full answer of a page that is data. */
  constructor(
    readonly frameOnly = false,
    readonly pageData = false,
  ) {
    this.out.bytes(MAGIC).u8(PROTOCOL_MAJOR).u8(frameOnly ? FLAGS.FRAME_ONLY : pageData ? FLAGS.PAGE_DATA : 0);
  }

  private frame(kind: number, uncompressed: number, payload: Uint8Array): void {
    if (payload.length > MAX_FRAME_BYTES || uncompressed > MAX_FRAME_BYTES) {
      throw new FrameError("frame_too_large", `a frame of kind 0x${kind.toString(16)} would be ${Math.max(payload.length, uncompressed)} bytes, over the limit of ${MAX_FRAME_BYTES}`);
    }
    this.out.u8(kind).u32le(uncompressed).u32le(payload.length).bytes(payload);
  }

  private expect(phase: Phase | readonly Phase[], what: string): void {
    if (![phase].flat().includes(this.phase)) throw new FrameError("out_of_order", `${what} cannot come ${CANNOT[this.phase]}`);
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
    this.phase = this.pageData && !this.frameOnly ? "data" : "first_frame";
    return this;
  }

  /** The page's first frame: the snapshot batch `snapshot`, as a zstd frame or plain. */
  firstFrame(snapshot: Uint8Array, form: FrameForm = "auto"): this {
    this.expect("first_frame", "a first frame");
    this.batch(KIND.FIRST_FRAME, KIND.FIRST_FRAME_ZSTD, snapshot, form, "the first frame");
    this.phase = this.frameOnly ? "tail" : "framed";
    return this;
  }

  /** `batch` as a frame of kind `zstd`, compressed, or `plain`, as it is. */
  private batch(plain: number, zstd: number, batch: Uint8Array, form: FrameForm, what: string, made?: Uint8Array): void {
    if (batch.length > MAX_FRAME_BYTES) {
      throw new FrameError("frame_too_large", `${what} would be ${batch.length} bytes, over the limit of ${MAX_FRAME_BYTES}`);
    }
    if (form === "plain") this.frame(plain, batch.length, batch);
    else this.frame(zstd, batch.length, made ?? zstdFrame(batch, form).bytes);
  }

  /**
   * Some of the content of a page that is read, as snapshots of articles, each after its length:
   * the blocks of one follow those of the one before. As many frames as it takes; `contentEnd`
   * says that they were all. A frame-only answer holds the first alone. `zstd` is `batches` as a
   * zstd frame, when it was made already.
   */
  content(batches: Uint8Array, form: FrameForm = "auto", zstd?: Uint8Array): this {
    this.expect(this.frameOnly ? "first_frame" : ["data", "growing"], "a page's content");
    this.batch(KIND.CONTENT, KIND.CONTENT_ZSTD, batches, form, "a page's content", zstd);
    this.phase = this.frameOnly ? "begun" : "growing";
    return this;
  }

  /** That the content written is all of the page. */
  contentEnd(): this {
    this.expect(["growing", "begun"], "the end of a page's content");
    this.frame(KIND.CONTENT_END, 0, new Uint8Array());
    this.phase = "tail";
    return this;
  }

  /** A 3D page's scene, in its written form (`encodeScene`): all there is of such a page after its route header. */
  scene(scene: Uint8Array, form: FrameForm = "auto"): this {
    this.expect(this.frameOnly ? "first_frame" : "data", "a scene");
    if (scene.length > SCENE_LIMITS.sceneBytes) throw new FrameError("frame_too_large", `the scene is ${scene.length} bytes, over the limit of ${SCENE_LIMITS.sceneBytes}`);
    this.batch(KIND.SCENE_DESC, KIND.SCENE_DESC_ZSTD, scene, form, "the scene");
    this.phase = "tail";
    return this;
  }

  /** That the page's logic stays on its server, as the instance `token` names there. `busy` when the client should ask at once: the page works, or has more to say. Only in a full stream, after its first frame. */
  serverPage(token: string, busy: boolean): this {
    this.expect("framed", "a page's token");
    if (!isToken(token)) throw new FrameError("bad_token", "a token is 1 to 128 letters, digits, `-` and `_`");
    const p = new ByteWriter(5 + token.length);
    p.u32le(token.length).bytes(new TextEncoder().encode(token)).u8(busy ? 1 : 0);
    const payload = p.finish();
    this.frame(KIND.SERVER_PAGE, payload.length, payload);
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

  /** The bytes written since the last were taken, for a stream that is sent while it is made. */
  take(): Uint8Array {
    const bytes = this.out.finish();
    this.out = new ByteWriter(64);
    return bytes;
  }

  /** The stream's bytes (those not taken). A stream without its route header (and not failed) is not one a reader takes, nor is one of a page that is data without that data, or whose content does not say that it is all. */
  finish(): Uint8Array {
    if (this.phase === "route_header") throw new FrameError("out_of_order", "a stream ends after its route header or a server error");
    if (this.phase === "data" || this.phase === "growing") throw new FrameError("out_of_order", "the stream of a page that is data ends after its content's end, its scene or a server error");
    return this.out.finish();
  }
}

/** A page's stream with `frame` (a snapshot batch) as its first frame, or none when its render failed. */
export function pageStream(target: string, capabilities: number, frame: Uint8Array | undefined, frameOnly: boolean, form: FrameForm = "auto"): Uint8Array {
  const w = new FrameWriter(frameOnly).routeHeader(target, capabilities);
  if (frame !== undefined) w.firstFrame(frame, form);
  return w.finish();
}

/** The full stream of a page whose logic runs on its server: its instance's first output `frame`, then its token. */
export function livePageStream(target: string, capabilities: number, frame: Uint8Array, token: string, busy: boolean, form: FrameForm = "auto"): Uint8Array {
  return new FrameWriter().routeHeader(target, capabilities).firstFrame(frame, form).serverPage(token, busy).finish();
}

/** A 3D page's stream: its scene, as `encodeScene` writes it. */
export function scenePageStream(target: string, scene: Uint8Array, frameOnly: boolean, form: FrameForm = "auto"): Uint8Array {
  return new FrameWriter(frameOnly, true).routeHeader(target).scene(scene, form).finish();
}

/** The stream of a page that could not be loaded: its route header, then why. `pageData` when the page is data. */
export function failedPageStream(target: string, capabilities: number, status: number, message: string, frameOnly: boolean, pageData = false): Uint8Array {
  return new FrameWriter(frameOnly, pageData).routeHeader(target, capabilities).serverError(status, message).finish();
}

/** A stream that holds only a server error. */
export function errorStream(status: number, message: string): Uint8Array {
  return new FrameWriter(false).serverError(status, message).finish();
}
