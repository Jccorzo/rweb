// zstd frames (RFC 8878), as the protocol's compressed frame kinds carry them
// (`docs/PROTOCOL.md`, section 4.2). With a Node that has zstd (`zlib.zstdCompressSync`), its
// compressor; without one, a frame of raw blocks: valid zstd that any decoder reads, no
// smaller than its input. Either way the frame declares its content size and needs a window
// no larger than that, so a reader that bounds its window by the declared length takes it.

import * as zlib from "node:zlib";

/** How a zstd frame was made. */
export type ZstdMethod = "native" | "raw";

/** The zstd frame magic number, little-endian. */
const MAGIC = [0x28, 0xb5, 0x2f, 0xfd];

/** The largest block a frame may hold. */
const BLOCK_MAX = 128 << 10;

interface NativeZstd {
  zstdCompressSync(data: Uint8Array, options: { params: Record<number, number> }): Uint8Array;
  constants: Record<string, number>;
}

function native(): NativeZstd | undefined {
  const z = zlib as unknown as Partial<NativeZstd>;
  return typeof z.zstdCompressSync === "function" && z.constants !== undefined ? (z as NativeZstd) : undefined;
}

/** Whether the running Node has its own zstd compressor. */
export function nativeZstdAvailable(): boolean {
  return native() !== undefined;
}

/** A zstd frame of raw blocks holding `data`: its content size declared, a single segment, no checksum. */
export function rawZstdFrame(data: Uint8Array): Uint8Array {
  const n = data.length;
  // Frame header descriptor: the content size field's size (bits 6-7), single segment (bit 5).
  let fcs: number[];
  let flag: number;
  if (n < 256) {
    flag = 0;
    fcs = [n];
  } else if (n < 65536 + 256) {
    flag = 1;
    const v = n - 256;
    fcs = [v & 0xff, v >>> 8];
  } else {
    flag = 2;
    fcs = [n & 0xff, (n >>> 8) & 0xff, (n >>> 16) & 0xff, n >>> 24];
  }
  const blocks = Math.max(1, Math.ceil(n / BLOCK_MAX));
  const out = new Uint8Array(4 + 1 + fcs.length + blocks * 3 + n);
  out.set(MAGIC, 0);
  out[4] = (flag << 6) | 0x20;
  out.set(fcs, 5);
  let at = 5 + fcs.length;
  for (let b = 0; b < blocks; b++) {
    const start = b * BLOCK_MAX;
    const size = Math.min(BLOCK_MAX, n - start);
    const last = b === blocks - 1 ? 1 : 0;
    // Block header: last block (bit 0), type 0 (raw, bits 1-2), size (bits 3-23).
    const h = last | (size << 3);
    out[at] = h & 0xff;
    out[at + 1] = (h >>> 8) & 0xff;
    out[at + 2] = (h >>> 16) & 0xff;
    out.set(data.subarray(start, start + size), at + 3);
    at += 3 + size;
  }
  return out;
}

/** Whether `frame` begins with a zstd frame header declaring `size` bytes of content and a window no larger than `max(size, 1 MiB)`, with no dictionary. */
export function headerFits(frame: Uint8Array, size: number): boolean {
  if (frame.length < 6 || MAGIC.some((b, i) => frame[i] !== b)) return false;
  const d = frame[4]!;
  if ((d & 0x03) !== 0 || (d & 0x08) !== 0) return false;
  const single = (d & 0x20) !== 0;
  const flag = d >>> 6;
  let at = 5;
  let window = 0;
  if (!single) {
    const w = frame[at++]!;
    const log = 10 + (w >>> 3);
    const base = 2 ** log;
    window = base + (base / 8) * (w & 7);
  }
  const fcsBytes = [single ? 1 : 0, 2, 4, 8][flag]!;
  if (fcsBytes === 0 || frame.length < at + fcsBytes) return false;
  let fcs = 0;
  for (let i = fcsBytes - 1; i >= 0; i--) fcs = fcs * 256 + frame[at + i]!;
  if (fcsBytes === 2) fcs += 256;
  if (fcs !== size) return false;
  return single || window <= Math.max(size, 1 << 20);
}

/**
 * `data` as a zstd frame: by the running Node's compressor when it has one and `method` is not
 * `raw` (at compression level `level`), else of raw blocks. A native frame whose header does not declare the content size, or
 * needs a larger window, is not used: the raw frame is. `method: "native"` on a Node without
 * zstd is an error.
 */
export function zstdFrame(data: Uint8Array, method: "auto" | ZstdMethod = "auto", level = 3): { bytes: Uint8Array; method: ZstdMethod } {
  const z = method === "raw" ? undefined : native();
  if (z === undefined) {
    if (method === "native") throw new Error("this Node has no zstd compressor (zlib.zstdCompressSync)");
    return { bytes: rawZstdFrame(data), method: "raw" };
  }
  const c = z.constants;
  const params: Record<number, number> = {};
  const set = (name: string, v: number) => {
    const k = c[name];
    if (k !== undefined) params[k] = v;
  };
  set("ZSTD_c_compressionLevel", level);
  set("ZSTD_c_windowLog", 20);
  set("ZSTD_c_contentSizeFlag", 1);
  set("ZSTD_c_checksumFlag", 0);
  const bytes = new Uint8Array(z.zstdCompressSync(data, { params }));
  if (!headerFits(bytes, data.length)) {
    if (method === "native") throw new Error("this Node's zstd frame does not declare its content size");
    return { bytes: rawZstdFrame(data), method: "raw" };
  }
  return { bytes, method: "native" };
}
