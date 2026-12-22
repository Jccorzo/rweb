// The content codings of a stream of plain frames (`docs/PROTOCOL.md`, section 4.11) and of the
// wasm shell's files (section 3.3): what compresses them is HTTP, for the client's HTTP to undo.

import * as zlib from "node:zlib";
import { takesCoding } from "./protocol.js";
import { isText } from "./request.js";
import { nativeZstdAvailable, zstdFrame, type ZstdMethod } from "./zstd.js";

/** A content coding: its name, and what it makes of a body. */
export interface Coding {
  readonly name: "zstd" | "gzip";
  /** What the entity tag of a file has after its hash, in this form. */
  readonly suffix: string;
  code(body: Uint8Array): Uint8Array;
  /** The same, smaller and slower: for what is compressed once and sent many times. */
  once(body: Uint8Array): Uint8Array;
}

/** zstd, whose window is 1 MiB: within what a browser takes. */
const ZSTD: Coding = {
  name: "zstd",
  suffix: ".zst",
  code: (body) => zstdFrame(body).bytes,
  once: (body) => zstdFrame(body, "auto", 19).bytes,
};
const GZIP: Coding = {
  name: "gzip",
  suffix: ".gz",
  code: (body) => new Uint8Array(zlib.gzipSync(body)),
  once: (body) => new Uint8Array(zlib.gzipSync(body, { level: 9 })),
};

/** The coding this Node compresses best with: zstd when it has it (and `method` is not `raw`), else gzip. */
export function bestCoding(method: "auto" | ZstdMethod): Coding {
  return method !== "raw" && nativeZstdAvailable() ? ZSTD : GZIP;
}

/**
 * The coding for a request with these `Accept-Encoding` lines: zstd when it takes it and this Node
 * has it (and `method` is not `raw`), else gzip when it takes that; `undefined` when the body goes
 * as it is. A line that is not text is not read.
 */
export function codingFor(acceptEncoding: readonly string[], method: "auto" | ZstdMethod): Coding | undefined {
  const lines = acceptEncoding.filter(isText);
  return [bestCoding(method), GZIP].find((c) => takesCoding(lines, c.name));
}
