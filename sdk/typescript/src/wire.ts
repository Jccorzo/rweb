// Bytes: unsigned LEB128 integers as the view format writes them (`docs/VIEW.md`, section 2),
// little-endian fixed-size integers as the protocol writes them, and UTF-8 that is never
// guessed at.

import { ViewError } from "./errors.js";

const encoder = new TextEncoder();

/** Whether `n` is an unsigned 32-bit integer. */
export function isU32(n: number): boolean {
  return Number.isInteger(n) && n >= 0 && n <= 0xffff_ffff;
}

/** The bytes of `n` in unsigned LEB128, shortest form (at most five). */
export function ulebLength(n: number): number {
  let len = 1;
  while (n >= 0x80) {
    n = Math.floor(n / 128);
    len += 1;
  }
  return len;
}

/**
 * The UTF-8 bytes of `s`. A string that is not well-formed Unicode (a lone surrogate) has no
 * UTF-8 form: it is refused rather than written with a replacement character.
 */
export function utf8(s: string): Uint8Array {
  if (!s.isWellFormed()) {
    throw new ViewError("invalid_utf8", "the text holds a lone surrogate, which UTF-8 cannot carry");
  }
  return encoder.encode(s);
}

/** How many bytes `s` takes in UTF-8 (`s` is well-formed). */
export function utf8Length(s: string): number {
  let n = 0;
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    if (c < 0x80) n += 1;
    else if (c < 0x800) n += 2;
    else if (c >= 0xd800 && c <= 0xdbff) {
      n += 4;
      i += 1;
    } else n += 3;
  }
  return n;
}

/** `parts`, one after another. */
export function concat(parts: readonly Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) {
    out.set(p, at);
    at += p.length;
  }
  return out;
}

/** A growing byte buffer. */
export class ByteWriter {
  private buf: Uint8Array;
  private len = 0;

  constructor(capacity = 64) {
    this.buf = new Uint8Array(Math.max(capacity, 16));
  }

  /** How many bytes it holds. */
  get length(): number {
    return this.len;
  }

  private reserve(n: number): void {
    if (this.len + n <= this.buf.length) return;
    let cap = this.buf.length * 2;
    while (cap < this.len + n) cap *= 2;
    const next = new Uint8Array(cap);
    next.set(this.buf.subarray(0, this.len));
    this.buf = next;
  }

  /** One byte. */
  u8(b: number): this {
    this.reserve(1);
    this.buf[this.len++] = b & 0xff;
    return this;
  }

  /** `n` (an unsigned 32-bit integer) in unsigned LEB128, shortest form. */
  uleb(n: number): this {
    if (!isU32(n)) throw new ViewError("integer_too_large", `${n} is not an unsigned 32-bit integer`);
    this.reserve(5);
    while (n >= 0x80) {
      this.buf[this.len++] = (n % 128) | 0x80;
      n = Math.floor(n / 128);
    }
    this.buf[this.len++] = n;
    return this;
  }

  /** `n` as two bytes, little-endian. */
  u16le(n: number): this {
    this.reserve(2);
    this.buf[this.len++] = n & 0xff;
    this.buf[this.len++] = (n >>> 8) & 0xff;
    return this;
  }

  /** `n` (an unsigned 32-bit integer) as four bytes, little-endian. */
  u32le(n: number): this {
    this.reserve(4);
    new DataView(this.buf.buffer, this.buf.byteOffset).setUint32(this.len, n >>> 0, true);
    this.len += 4;
    return this;
  }

  /** `x` as an IEEE 754 binary32, little-endian. */
  f32le(x: number): this {
    this.reserve(4);
    new DataView(this.buf.buffer, this.buf.byteOffset).setFloat32(this.len, x, true);
    this.len += 4;
    return this;
  }

  /** Raw bytes. */
  bytes(b: Uint8Array): this {
    this.reserve(b.length);
    this.buf.set(b, this.len);
    this.len += b.length;
    return this;
  }

  /** A copy of what it holds. */
  finish(): Uint8Array {
    return this.buf.slice(0, this.len);
  }
}

const strictUtf8 = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

/**
 * Bytes being read, each integer in its one accepted form and each length checked against the
 * bytes that remain. Whatever is wrong is a `ViewError` with its offset; nothing is guessed.
 */
export class ByteReader {
  private at = 0;

  /** Reads `bytes`; `base` is where they start in what is being read as a whole, for the offsets of errors. */
  constructor(
    private readonly bytes: Uint8Array,
    private readonly base = 0,
  ) {}

  /** Where the next byte is, in the whole. */
  get offset(): number {
    return this.base + this.at;
  }

  /** How many bytes are left. */
  get left(): number {
    return this.bytes.length - this.at;
  }

  /** The next byte. */
  u8(): number {
    if (this.left === 0) throw new ViewError("unexpected_end", "the bytes end where one is due", { offset: this.offset });
    return this.bytes[this.at++]!;
  }

  /** An unsigned 32-bit integer in unsigned LEB128, refused in any form but its shortest. */
  uleb(): number {
    const first = this.offset;
    let n = 0;
    for (let i = 0; ; i++) {
      const b = this.u8();
      if (i === 4 && b > 0x0f) throw new ViewError("integer_too_large", "an integer past 32 bits", { offset: first });
      n += (b & 0x7f) * 2 ** (7 * i);
      if ((b & 0x80) === 0) {
        if (b === 0 && i > 0) throw new ViewError("overlong_integer", "an integer in a longer form than it needs", { offset: first });
        return n;
      }
    }
  }

  /** An IEEE 754 binary32, little-endian, whatever number it is. */
  f32le(): number {
    if (this.left < 4) throw new ViewError("unexpected_end", "the bytes end where a number is due", { offset: this.offset + this.left });
    const n = new DataView(this.bytes.buffer, this.bytes.byteOffset + this.at, 4).getFloat32(0, true);
    this.at += 4;
    return n;
  }

  /** A length and that many bytes, as a reader of their own. */
  sized(): ByteReader {
    const first = this.offset;
    const len = this.uleb();
    if (len > this.left) throw new ViewError("length_past_end", `a length of ${len} with ${this.left} bytes left`, { offset: first });
    const r = new ByteReader(this.bytes.subarray(this.at, this.at + len), this.offset);
    this.at += len;
    return r;
  }

  /** Everything left, as it is. */
  rest(): Uint8Array {
    const out = this.bytes.subarray(this.at);
    this.at = this.bytes.length;
    return out;
  }

  /** Everything left, as UTF-8. */
  text(): string {
    const first = this.offset;
    try {
      return strictUtf8.decode(this.rest());
    } catch {
      throw new ViewError("invalid_utf8", "not UTF-8", { offset: first });
    }
  }

  /** Refuses bytes after what was to be read. */
  end(): void {
    if (this.left > 0) throw new ViewError("trailing_bytes", `${this.left} bytes left over`, { offset: this.offset });
  }
}

/** Bytes as lowercase hex. */
export function toHex(b: Uint8Array): string {
  let out = "";
  for (const x of b) out += x.toString(16).padStart(2, "0");
  return out;
}

/** Hex (an even number of hex digits, either case) as bytes; `undefined` when it is not. */
export function fromHex(s: string): Uint8Array | undefined {
  if (s.length % 2 !== 0 || !/^[0-9a-fA-F]*$/.test(s)) return undefined;
  const out = new Uint8Array(s.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(s.slice(2 * i, 2 * i + 2), 16);
  return out;
}
