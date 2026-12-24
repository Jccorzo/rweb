// Frame streams and zstd frames: the bytes the protocol gives, and refusals of what a reader
// would refuse, before anything is written.

import assert from "node:assert/strict";
import { test } from "node:test";
import * as zlib from "node:zlib";

import { FrameError } from "../src/errors.js";
import { errorStream, failedPageStream, FrameWriter, livePageStream, MAX_FRAME_BYTES, MAX_TARGET_BYTES, pageStream } from "../src/frames.js";
import { capabilityMask } from "../src/protocol.js";
import { SCENE_LIMITS } from "../src/scene.js";
import { toHex } from "../src/wire.js";
import { headerFits, nativeZstdAvailable, rawZstdFrame, zstdFrame } from "../src/zstd.js";

/** Reads a zstd frame made only of raw blocks: its content. */
function readRaw(frame: Uint8Array): Uint8Array {
  const d = frame[4]!;
  const fcs = [1, 2, 4, 8][d >>> 6]!;
  let at = 5 + fcs;
  const parts: Uint8Array[] = [];
  for (;;) {
    const h = frame[at]! | (frame[at + 1]! << 8) | (frame[at + 2]! << 16);
    assert.equal((h >>> 1) & 3, 0, "a raw block");
    const size = h >>> 3;
    parts.push(frame.subarray(at + 3, at + 3 + size));
    at += 3 + size;
    if (h & 1) break;
  }
  assert.equal(at, frame.length, "nothing after the last block");
  return new Uint8Array(Buffer.concat(parts));
}

const sizes = [0, 1, 255, 256, 65791, 65792, 131072, 131073, 300000];

function bytes(n: number): Uint8Array {
  const b = new Uint8Array(n);
  for (let i = 0; i < n; i++) b[i] = (i * 31 + (i >> 8)) & 0xff;
  return b;
}

test("a raw zstd frame declares its size and holds its input", () => {
  for (const n of sizes) {
    const data = bytes(n);
    const frame = rawZstdFrame(data);
    assert.deepEqual([...frame.subarray(0, 4)], [0x28, 0xb5, 0x2f, 0xfd], `${n}: the magic number`);
    assert.ok(headerFits(frame, n), `${n}: the header declares the size`);
    assert.ok(!headerFits(frame, n + 1), `${n}: and only that size`);
    assert.deepEqual(readRaw(frame), data, `${n}: the content`);
  }
});

test("a raw zstd frame of nothing is one empty last block", () => {
  assert.equal(toHex(rawZstdFrame(new Uint8Array())), "28b52ffd2000010000");
});

test("a native zstd frame, where Node has zstd, declares its size and decodes", { skip: !nativeZstdAvailable() && "this Node has no zstd" }, () => {
  const z = zlib as unknown as { zstdDecompressSync(b: Uint8Array): Uint8Array };
  for (const n of sizes) {
    const data = bytes(n);
    const { bytes: frame, method } = zstdFrame(data, "native");
    assert.equal(method, "native");
    assert.ok(headerFits(frame, n), `${n}: the header declares the size`);
    assert.deepEqual(new Uint8Array(z.zstdDecompressSync(frame)), data, `${n}: the content`);
  }
});

test("without Node's zstd, frames are raw, and asking for native is an error", { skip: nativeZstdAvailable() && "this Node has zstd" }, () => {
  assert.equal(zstdFrame(bytes(10)).method, "raw");
  assert.throws(() => zstdFrame(bytes(10), "native"), /no zstd/);
});

test("a page's stream: header, route header, first frame", () => {
  const snapshot = new Uint8Array([0x02, 0x03, 0x01, 0x01, 0x00, 0x0e, 0x01, 0x01]);
  const full = pageStream("/a/{id}", capabilityMask(["Navigator"]), snapshot, false, "raw");
  const zst = rawZstdFrame(snapshot);
  const want =
    "5257454202" + "00" +
    // ROUTE_HEADER: kind, uncompressed length, wire length, then the target and the mask.
    "01" + "0f000000" + "0f000000" + "07000000" + toHex(new TextEncoder().encode("/a/{id}")) + "04000000" +
    // FIRST_FRAME_ZSTD: the declared length is the snapshot's.
    "42" + "08000000" + toHex(new Uint8Array(new Uint32Array([zst.length]).buffer)) + toHex(zst);
  assert.equal(toHex(full), want);
  const frameOnly = pageStream("/a/{id}", 0, undefined, true, "raw");
  assert.equal(toHex(frameOnly), "5257454202" + "10" + "01" + "0f000000" + "0f000000" + "07000000" + toHex(new TextEncoder().encode("/a/{id}")) + "00000000");
});

test("a stream of a server error holds only it", () => {
  const s = errorStream(404, "not found");
  assert.equal(toHex(s), "525745420200" + "7f" + "0b000000" + "0b000000" + "9401" + toHex(new TextEncoder().encode("not found")));
});

test("a live page's stream: the token after the first frame, and a failure in the frame's place", () => {
  const s = livePageStream("/", 0, new Uint8Array([9]), "ab-_9", true, "raw");
  const head = "5257454202" + "00" + "01" + "09000000" + "09000000" + "01000000" + "2f" + "00000000";
  const zst = rawZstdFrame(new Uint8Array([9]));
  // SERVER_PAGE: the token's length, the token, then the flags, whose bit 0 is `busy`.
  assert.equal(toHex(s), head + "42" + "01000000" + toHex(new Uint8Array(new Uint32Array([zst.length]).buffer)) + toHex(zst) + "46" + "0a000000" + "0a000000" + "05000000" + "61622d5f39" + "01");
  assert.equal(toHex(livePageStream("/", 0, new Uint8Array([9]), "a", false, "raw")).slice(-12), "010000006100");
  assert.equal(toHex(failedPageStream("/", 0, 403, "no", false)), head + "7f" + "04000000" + "04000000" + "9301" + "6e6f");
});

/** Asserts that `f` is refused with `code`. */
function refuses(f: () => unknown, code: string) {
  assert.throws(f, (e: unknown) => e instanceof FrameError && e.code === code);
}

test("the writer refuses what a reader would refuse, writing nothing", () => {
  refuses(() => new FrameWriter().firstFrame(new Uint8Array()), "out_of_order");
  refuses(() => new FrameWriter().finish(), "out_of_order");
  refuses(() => new FrameWriter().routeHeader("/").routeHeader("/"), "out_of_order");
  refuses(() => new FrameWriter().routeHeader("/").firstFrame(new Uint8Array()).firstFrame(new Uint8Array()), "out_of_order");
  refuses(() => new FrameWriter().serverError(500, "x").routeHeader("/"), "out_of_order");
  refuses(() => new FrameWriter().serverError(500, "x").serverError(500, "y"), "out_of_order");
  const framed = (frameOnly = false) => new FrameWriter(frameOnly).routeHeader("/").firstFrame(new Uint8Array());
  refuses(() => new FrameWriter().routeHeader("/").serverPage("a", false), "out_of_order");
  refuses(() => framed(true).serverPage("a", false), "out_of_order");
  refuses(() => framed().serverPage("a", false).serverPage("a", false), "out_of_order");
  for (const token of ["", "a b", "é", "a".repeat(129)]) refuses(() => framed().serverPage(token, false), "bad_token");
  assert.doesNotThrow(() => framed().serverPage("a".repeat(128), false).serverError(500, "x").finish());
  refuses(() => new FrameWriter().routeHeader("/" + "a".repeat(MAX_TARGET_BYTES)), "target_too_long");
  assert.doesNotThrow(() => new FrameWriter().routeHeader("/" + "a".repeat(MAX_TARGET_BYTES - 1)));
  refuses(() => new FrameWriter().routeHeader("/", 1 << 7), "unknown_capability");
  refuses(() => new FrameWriter().routeHeader("/", -1), "unknown_capability");
  refuses(() => new FrameWriter().routeHeader("/\ud800"), "invalid_utf8");
  refuses(() => new FrameWriter().serverError(99, "x"), "bad_status");
  refuses(() => new FrameWriter().routeHeader("/").firstFrame(new Uint8Array(MAX_FRAME_BYTES + 1)), "frame_too_large");
  // A page that is data has content, until it says that it is all, and nothing else.
  const nothing = new Uint8Array();
  const data = () => new FrameWriter(false, true).routeHeader("/");
  refuses(() => data().firstFrame(nothing), "out_of_order");
  refuses(() => data().contentEnd(), "out_of_order");
  refuses(() => data().finish(), "out_of_order");
  refuses(() => data().content(nothing).finish(), "out_of_order");
  refuses(() => data().content(nothing).content(nothing).contentEnd().content(nothing), "out_of_order");
  refuses(() => new FrameWriter().routeHeader("/").content(nothing), "out_of_order");
  refuses(() => new FrameWriter(true).routeHeader("/").content(nothing).content(nothing), "out_of_order");
  assert.doesNotThrow(() => data().content(nothing).serverError(500, "x").finish());
  assert.doesNotThrow(() => new FrameWriter(true).routeHeader("/").content(nothing).finish());
  // Or its scene, whole, and nothing else.
  refuses(() => data().scene(nothing).scene(nothing), "out_of_order");
  refuses(() => data().scene(nothing).content(nothing), "out_of_order");
  refuses(() => data().content(nothing).scene(nothing), "out_of_order");
  refuses(() => new FrameWriter().routeHeader("/").scene(nothing), "out_of_order");
  refuses(() => new FrameWriter(true).routeHeader("/").scene(nothing).firstFrame(nothing), "out_of_order");
  refuses(() => new FrameWriter(false, true).scene(nothing), "out_of_order");
  for (const form of ["raw", "plain"] as const) {
    refuses(() => data().scene(new Uint8Array(SCENE_LIMITS.sceneBytes + 1), form), "frame_too_large");
    assert.doesNotThrow(() => data().scene(new Uint8Array(SCENE_LIMITS.sceneBytes), form).finish());
  }
  assert.doesNotThrow(() => data().scene(nothing).serverError(500, "x").finish());
  assert.doesNotThrow(() => new FrameWriter(true).routeHeader("/").scene(nothing).finish());
  // A refused frame leaves the stream as it was.
  const w = new FrameWriter().routeHeader("/");
  refuses(() => w.firstFrame(new Uint8Array(MAX_FRAME_BYTES + 1)), "frame_too_large");
  assert.doesNotThrow(() => w.firstFrame(new Uint8Array(1)).finish());
});
