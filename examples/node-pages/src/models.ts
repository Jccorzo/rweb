// The showroom's models, made when the server starts: no binary file in the repository, and
// nothing downloaded. A model is a glTF binary (`.glb`): a JSON that says what is where, then the
// numbers and pictures it speaks of. These are one box each, a parcel with a strip of tape and a
// floor; whatever writes glTF, a modelling program or a library, makes as good a model.

import type { IncomingMessage, ServerResponse } from "node:http";
import * as zlib from "node:zlib";

import { ByteWriter, concat, targetPath, utf8 } from "../../../sdk/typescript/dist/src/index.js";

type Size = readonly [number, number, number];

/** The six sides of a box: the way each faces, and the ways its picture's right and top go. */
const SIDES: readonly (readonly [Size, Size, Size])[] = [
  [[1, 0, 0], [0, 0, -1], [0, 1, 0]],
  [[-1, 0, 0], [0, 0, 1], [0, 1, 0]],
  [[0, 1, 0], [1, 0, 0], [0, 0, -1]],
  [[0, -1, 0], [1, 0, 0], [0, 0, 1]],
  [[0, 0, 1], [1, 0, 0], [0, 1, 0]],
  [[0, 0, -1], [-1, 0, 0], [0, 1, 0]],
];

/** A box around the origin, each side with corners of its own: positions, normals, places in the picture, and triangles, counter-clockwise from outside. */
function box(size: Size) {
  const positions: number[] = [];
  const normals: number[] = [];
  const places: number[] = [];
  const triangles: number[] = [];
  for (const [normal, right, top] of SIDES) {
    const first = positions.length / 3;
    for (const [x, y] of [[-1, -1], [1, -1], [1, 1], [-1, 1]] as const) {
      for (const k of [0, 1, 2] as const) positions.push(((normal[k] + right[k] * x + top[k] * y) * size[k]) / 2);
      normals.push(...normal);
      places.push((x + 1) / 2, (1 - y) / 2);
    }
    for (const corner of [0, 1, 2, 0, 2, 3]) triangles.push(first + corner);
  }
  return { positions, normals, places, triangles };
}

/** `numbers` as binary32, little-endian. */
const floats = (numbers: readonly number[]) => numbers.reduce((out, n) => out.f32le(n), new ByteWriter()).finish();
/** `numbers` as 32-bit integers, little-endian. */
const integers = (numbers: readonly number[]) => numbers.reduce((out, n) => out.u32le(n), new ByteWriter()).finish();
/** `n` as a PNG has it: 4 bytes, the highest first. */
const bigEndian = (n: number) => integers([n]).reverse();

/** What a box is made of: its color, or its picture, and how rough it is. */
interface Surface {
  readonly color?: readonly [number, number, number, number];
  /** A PNG. */
  readonly picture?: Uint8Array;
  readonly roughness: number;
}

/** A `.glb` of one box of `size` whose middle is at `at`. */
function boxModel(size: Size, at: Size, surface: Surface): Uint8Array {
  const { positions, normals, places, triangles } = box(size);
  const edge = size.map((s) => s / 2);
  // Every part of the binary chunk starts at a multiple of 4 bytes, and only a PNG is no multiple long.
  const parts = [floats(positions), floats(normals), floats(places), integers(triangles)];
  if (surface.picture !== undefined) parts.push(concat([surface.picture, new Uint8Array(-surface.picture.length & 3)]));
  let byteOffset = 0;
  const bufferViews = parts.map((part, i) => {
    const view = { buffer: 0, byteOffset, byteLength: i === 4 ? surface.picture!.length : part.length };
    byteOffset += part.length;
    return view;
  });
  const [FLOAT, UNSIGNED_INT] = [5126, 5125];
  const corners = positions.length / 3;
  const document = {
    asset: { version: "2.0" },
    scene: 0,
    scenes: [{ nodes: [0] }],
    nodes: [{ mesh: 0, translation: at }],
    meshes: [{ primitives: [{ attributes: { POSITION: 0, NORMAL: 1, TEXCOORD_0: 2 }, indices: 3, material: 0 }] }],
    accessors: [
      { bufferView: 0, componentType: FLOAT, count: corners, type: "VEC3", min: edge.map((e) => -e), max: edge },
      { bufferView: 1, componentType: FLOAT, count: corners, type: "VEC3" },
      { bufferView: 2, componentType: FLOAT, count: corners, type: "VEC2" },
      { bufferView: 3, componentType: UNSIGNED_INT, count: triangles.length, type: "SCALAR" },
    ],
    materials: [
      {
        pbrMetallicRoughness: {
          baseColorFactor: surface.color ?? [1, 1, 1, 1],
          metallicFactor: 0,
          roughnessFactor: surface.roughness,
          ...(surface.picture === undefined ? {} : { baseColorTexture: { index: 0 } }),
        },
      },
    ],
    ...(surface.picture === undefined ? {} : { images: [{ bufferView: 4, mimeType: "image/png" }], textures: [{ source: 0 }] }),
    bufferViews,
    buffers: [{ byteLength: byteOffset }],
  };
  const json = utf8(JSON.stringify(document));
  const chunk = (type: string, bytes: Uint8Array) => concat([integers([bytes.length]), utf8(type), bytes]);
  const chunks = concat([chunk("JSON", concat([json, new Uint8Array(-json.length & 3).fill(0x20)])), chunk("BIN\0", concat(parts))]);
  return concat([utf8("glTF"), integers([2, 12 + chunks.length]), chunks]);
}

/** The checksum of a PNG's chunk (CRC-32). */
function checksum(bytes: Uint8Array): number {
  let c = 0xffffffff;
  for (const byte of bytes) {
    c ^= byte;
    for (let bit = 0; bit < 8; bit++) c = (c >>> 1) ^ (c & 1 ? 0xedb88320 : 0);
  }
  return ~c >>> 0;
}

/** A PNG of `side` pixels each way: red, green and blue of each, from `pixel`. */
function png(side: number, pixel: (x: number, y: number) => readonly [number, number, number]): Uint8Array {
  const chunk = (type: string, bytes: Uint8Array) => {
    const named = concat([utf8(type), bytes]);
    return concat([bigEndian(bytes.length), named, bigEndian(checksum(named))]);
  };
  // 8 bits a channel, and three channels.
  const about = concat([bigEndian(side), bigEndian(side), new Uint8Array([8, 2, 0, 0, 0])]);
  const rows: number[] = [];
  for (let y = 0; y < side; y++) {
    // The row as it is: no filter.
    rows.push(0);
    for (let x = 0; x < side; x++) rows.push(...pixel(x, y));
  }
  const pixels = new Uint8Array(zlib.deflateSync(new Uint8Array(rows)));
  return concat([new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), chunk("IHDR", about), chunk("IDAT", pixels), chunk("IEND", new Uint8Array())]);
}

/** Cardboard with a strip of tape down its middle. */
const cardboard = png(64, (x, y) => {
  if (x >= 28 && x < 36) return [200, 190, 160];
  const grain = (x * 7 + y * 13) % 11;
  return [170 + grain, 120 + grain, 70];
});

/** The models, by the path each is served at. */
export const MODELS: ReadonlyMap<string, Uint8Array> = new Map([
  ["/models/parcel.glb", boxModel([1, 1, 1], [0, 0, 0], { picture: cardboard, roughness: 0.8 })],
  ["/models/floor.glb", boxModel([12, 0.1, 8], [0, -0.05, 0], { color: [0.35, 0.35, 0.38, 1], roughness: 0.9 })],
]);

/** Answers `req` when it is for a model, and says whether it was. */
export function answerModel(req: IncomingMessage, res: ServerResponse): boolean {
  const model = MODELS.get(targetPath(req.url ?? "/"));
  if (model === undefined) return false;
  req.resume();
  if (req.method !== "GET" && req.method !== "HEAD") {
    res.writeHead(405, { allow: "GET, HEAD" }).end();
    return true;
  }
  res.writeHead(200, { "content-type": "model/gltf-binary", "content-length": model.length });
  res.end(req.method === "HEAD" ? undefined : model);
  return true;
}
