// The wasm shell's files (`docs/PROTOCOL.md`, section 3.3): the small WebAssembly program that
// runs a page in an ordinary browser, and the scripts that load it (`docs/WEB.md`). A site given
// them serves each at `/_rweb/shell/<hash>/<name>`, where `<hash>` names the whole set, and the
// HTML of its pages with logic loads them. They are read once and never change: a new build of
// the shell is another hash, served by a restarted server.

import * as fs from "node:fs";
import * as path from "node:path";

import { blake3 } from "./blake3.js";
import { bestCoding, type Coding } from "./coding.js";
import { SiteError } from "./errors.js";
import { MEDIA_SCRIPT, MEDIA_WASM, SHELL_PREFIX, takesCoding } from "./protocol.js";
import { isText, plain, type Answer, type SiteRequest } from "./request.js";
import { concat, toHex, utf8 } from "./wire.js";

/** The module script every page that runs loads. */
export const SHELL_ENTRY = "boot.js";
/** The most bytes the shell's files may have together. */
export const MAX_SHELL_BYTES = 64 << 20;
/** The most characters the name of one may have. */
const MAX_NAME = 128;

/** One file of the shell. */
export interface ShellFile {
  readonly name: string;
  readonly bytes: Uint8Array;
  /** The BLAKE3 hash of its bytes, in hex: its entity tag, between quotes. */
  readonly hash: string;
  readonly contentType: string;
}

/** The `Content-Type` of the file `name`; `undefined` for one the shell cannot have. */
function typeOf(name: string): string | undefined {
  if (name.length > MAX_NAME || !/^[A-Za-z0-9_-][A-Za-z0-9_.-]*\.(js|wasm)$/.test(name) || name.includes("..")) return undefined;
  return name.endsWith(".js") ? MEDIA_SCRIPT : MEDIA_WASM;
}

/** `n` as 8 bytes, little-endian. */
function u64(n: number): Uint8Array {
  const out = new Uint8Array(8);
  new DataView(out.buffer).setBigUint64(0, BigInt(n), true);
  return out;
}

/** The shell's files, and the hash that names them. */
export class ShellAssets {
  /** The hash of the set: 64 lowercase hex digits. */
  readonly hash: string;
  /** The files, by name. */
  readonly files: readonly ShellFile[];

  private constructor(files: readonly ShellFile[]) {
    this.files = files;
    this.hash = toHex(blake3(concat(files.flatMap((f) => [u64(f.name.length), utf8(f.name), u64(f.bytes.length), f.bytes]))));
  }

  /** The shell made of `files` (name and bytes): each a plain `*.js` or `*.wasm`, one of them `boot.js`, at most 64 MiB together. Anything else is a `SiteError`. */
  static fromFiles(files: Iterable<readonly [string, Uint8Array]>): ShellAssets {
    const out: ShellFile[] = [];
    let total = 0;
    for (const [name, bytes] of files) {
      const contentType = typeOf(name);
      if (contentType === undefined) {
        throw new SiteError(`\`${name}\` is not a shell file name (letters, digits, \`_\`, \`-\` and \`.\`, ending in \`.js\` or \`.wasm\`)`);
      }
      if (out.some((f) => f.name === name)) throw new SiteError(`the shell has two files named \`${name}\``);
      total += bytes.length;
      ShellAssets.bounded(total);
      out.push({ name, bytes, hash: toHex(blake3(bytes)), contentType });
    }
    if (!out.some((f) => f.name === SHELL_ENTRY)) throw new SiteError(`the shell has no \`${SHELL_ENTRY}\``);
    // By their bytes, which are ASCII.
    return new ShellAssets(out.sort((a, b) => (a.name < b.name ? -1 : 1)));
  }

  /** The shell in folder `dir`, as its build writes it: its files named `*.js` or `*.wasm` (anything else there is left out), read whole. */
  static fromDir(dir: string): ShellAssets {
    const files: [string, Uint8Array][] = [];
    let total = 0;
    try {
      for (const name of fs.readdirSync(dir)) {
        if (!/\.(js|wasm)$/.test(name) || name.startsWith(".")) continue;
        const file = path.join(dir, name);
        const stat = fs.statSync(file);
        if (!stat.isFile()) continue;
        total += stat.size;
        ShellAssets.bounded(total);
        files.push([name, new Uint8Array(fs.readFileSync(file))]);
      }
    } catch (err) {
      if (err instanceof SiteError) throw err;
      throw new SiteError(`the shell's files cannot be read: ${err instanceof Error ? err.message : String(err)}`);
    }
    return ShellAssets.fromFiles(files);
  }

  private static bounded(total: number): void {
    if (total > MAX_SHELL_BYTES) throw new SiteError(`the shell's files are ${total} bytes, more than ${MAX_SHELL_BYTES}`);
  }

  /** The path of the file `name`. */
  path(name: string): string {
    return `${SHELL_PREFIX}${this.hash}/${name}`;
  }

  /** The file a request path names: this set's hash and one of its names, exactly as `path` writes them. */
  lookup(requested: string): ShellFile | undefined {
    return this.files.find((f) => this.path(f.name) === requested);
  }
}

/** Answers requests for the shell's files. Each is compressed once, here, and kept so where that is smaller. */
export class ShellFiles {
  private readonly coding: Coding;
  private readonly coded = new Map<string, Uint8Array>();

  constructor(
    readonly assets: ShellAssets,
    zstd: "auto" | "native" | "raw",
  ) {
    this.coding = bestCoding(zstd);
    for (const { name, bytes } of assets.files) {
      const coded = this.coding.once(bytes);
      if (coded.length < bytes.length) this.coded.set(name, coded);
    }
  }

  /** The answer to `req`, whose path is under the shell's prefix. */
  answer(req: SiteRequest): Answer {
    const head = req.method === "HEAD";
    if (req.method !== "GET" && !head) {
      const a = plain(405, "method not allowed", false);
      return { ...a, headers: [...a.headers, ["allow", "GET, HEAD"]] };
    }
    const file = this.assets.lookup(req.path);
    if (file === undefined) return plain(404, "not found", false);
    const lines = (name: string) => (req.headers.get(name) ?? []).filter(isText);
    const coded = takesCoding(lines("accept-encoding"), this.coding.name) ? this.coded.get(file.name) : undefined;
    const etag = `"${file.hash}${coded === undefined ? "" : this.coding.suffix}"`;
    const kept: [string, string][] = [
      ["cache-control", "public, max-age=31536000, immutable"],
      ["etag", etag],
      ["vary", "Accept-Encoding"],
      ["x-content-type-options", "nosniff"],
    ];
    const has = lines("if-none-match").flatMap((v) => v.split(",")).some((t) => t.trim() === etag || t.trim() === "*");
    if (has) return { status: 304, headers: kept, body: new Uint8Array() };
    const headers: [string, string][] = [["content-type", file.contentType], ...kept];
    if (coded !== undefined) headers.push(["content-encoding", this.coding.name]);
    return { status: 200, headers, body: head ? new Uint8Array() : (coded ?? file.bytes) };
  }
}
