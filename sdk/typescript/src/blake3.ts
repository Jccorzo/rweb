// BLAKE3, unkeyed, with 32 bytes of output: what names the wasm shell's files
// (`docs/PROTOCOL.md`, section 3.3). Node has no BLAKE3 of its own. It hashes files once, when a
// site starts, and guards nothing: an address only has to be the one of its content.

const IV = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19] as const;

/** Where each word of the message goes for the next round. */
const PERMUTATION = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8] as const;

/** The words of the state each step of a round mixes: its columns, then its diagonals. */
const STEPS = [
  [0, 4, 8, 12],
  [1, 5, 9, 13],
  [2, 6, 10, 14],
  [3, 7, 11, 15],
  [0, 5, 10, 15],
  [1, 6, 11, 12],
  [2, 7, 8, 13],
  [3, 4, 9, 14],
] as const;

const BLOCK = 64;
const CHUNK = 1024;

const CHUNK_START = 1;
const CHUNK_END = 2;
const PARENT = 4;
const ROOT = 8;

/** What is left to compress of a node of the tree: with `ROOT` among its flags, it gives the hash. */
interface Node {
  readonly cv: ArrayLike<number>;
  readonly words: Uint32Array;
  readonly counter: number;
  readonly size: number;
  readonly flags: number;
}

/** The chaining value of `node`, with `more` among its flags. */
function compress(node: Node, more = 0): Uint32Array {
  const { cv, counter, size, flags } = node;
  const v = new Uint32Array(16);
  for (let i = 0; i < 8; i++) v[i] = cv[i]!;
  for (let i = 0; i < 4; i++) v[8 + i] = IV[i]!;
  v[12] = counter;
  v[13] = Math.floor(counter / 2 ** 32);
  v[14] = size;
  v[15] = flags | more;
  let m = node.words;
  for (let round = 0; round < 7; round++) {
    if (round > 0) m = Uint32Array.from(PERMUTATION, (i) => m[i]!);
    STEPS.forEach(([a, b, c, d], i) => {
      let x = (v[a]! + v[b]! + m[2 * i]!) | 0;
      let w = v[d]! ^ x;
      w = (w >>> 16) | (w << 16);
      let z = (v[c]! + w) | 0;
      let y = v[b]! ^ z;
      y = (y >>> 12) | (y << 20);
      x = (x + y + m[2 * i + 1]!) | 0;
      w ^= x;
      w = (w >>> 8) | (w << 24);
      z = (z + w) | 0;
      y ^= z;
      v[a] = x;
      v[b] = (y >>> 7) | (y << 25);
      v[c] = z;
      v[d] = w;
    });
  }
  return v.slice(0, 8).map((x, i) => x ^ v[i + 8]!);
}

/** `block`, of at most 64 bytes, as sixteen words, zeros after its end. */
function words(block: Uint8Array): Uint32Array {
  const out = new Uint32Array(BLOCK / 4);
  block.forEach((byte, i) => {
    out[i >>> 2]! |= byte << (8 * (i & 3));
  });
  return out;
}

/** Chunk `counter` of the input, whose bytes are `chunk`: its last block is left. */
function chunkNode(chunk: Uint8Array, counter: number): Node {
  let cv: ArrayLike<number> = IV;
  let flags = CHUNK_START;
  let at = 0;
  for (; chunk.length - at > BLOCK; at += BLOCK) {
    cv = compress({ cv, words: words(chunk.subarray(at, at + BLOCK)), counter, size: BLOCK, flags });
    flags = 0;
  }
  const last = chunk.subarray(at);
  return { cv, words: words(last), counter, size: last.length, flags: flags | CHUNK_END };
}

function parentNode(left: Uint32Array, right: Uint32Array): Node {
  const both = new Uint32Array(16);
  both.set(left);
  both.set(right, 8);
  return { cv: IV, words: both, counter: 0, size: BLOCK, flags: PARENT };
}

/** The BLAKE3 hash of `data`: 32 bytes. */
export function blake3(data: Uint8Array): Uint8Array {
  // The whole subtrees to the left of what comes next, largest first: one for each bit of how many chunks they hold.
  const left: Uint32Array[] = [];
  const chunks = Math.max(1, Math.ceil(data.length / CHUNK));
  for (let i = 0; i < chunks - 1; i++) {
    let cv = compress(chunkNode(data.subarray(i * CHUNK, (i + 1) * CHUNK), i));
    for (let whole = i + 1; whole % 2 === 0; whole /= 2) cv = compress(parentNode(left.pop()!, cv));
    left.push(cv);
  }
  let node = chunkNode(data.subarray((chunks - 1) * CHUNK), chunks - 1);
  while (left.length > 0) node = parentNode(left.pop()!, compress(node));
  const out = new Uint8Array(32);
  const view = new DataView(out.buffer);
  compress(node, ROOT).forEach((word, i) => view.setUint32(4 * i, word, true));
  return out;
}
