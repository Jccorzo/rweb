// The content coding of a stream of plain frames (`docs/PROTOCOL.md`, section 4.11): what
// compresses it is HTTP, for the client's HTTP to undo.

import * as zlib from "node:zlib";
import { takesCoding } from "./protocol.js";
import { isText } from "./request.js";
import { nativeZstdAvailable, zstdFrame, type ZstdMethod } from "./zstd.js";

/** A content coding: its name, and what it makes of a body. */
export interface Coding {
  readonly name: "zstd" | "gzip";
  code(body: Uint8Array): Uint8Array;
}

/** zstd, whose window is 1 MiB: within what a browser takes. */
const ZSTD: Coding = { name: "zstd", code: (body) => zstdFrame(body).bytes };
const GZIP: Coding = { name: "gzip", code: (body) => new Uint8Array(zlib.gzipSync(body)) };

/**
 * The coding for a request with these `Accept-Encoding` lines: zstd when it takes it and this Node
 * has it (and `method` is not `raw`), else gzip when it takes that; `undefined` when the body goes
 * as it is. A line that is not text is not read.
 */
export function codingFor(acceptEncoding: readonly string[], method: "auto" | ZstdMethod): Coding | undefined {
  const lines = acceptEncoding.filter(isText);
  if (method !== "raw" && nativeZstdAvailable() && takesCoding(lines, "zstd")) return ZSTD;
  return takesCoding(lines, "gzip") ? GZIP : undefined;
}
