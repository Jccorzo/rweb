// A 3D scene and its written form (`docs/SCENE.md`), and a page that shows one
// (`docs/PROTOCOL.md`, section 4.9). A scene is plain data: a camera, lights, models by the
// address of their glTF file, a background and a shader. `encodeScene` gives its one encoding,
// the bytes the Rust writer gives, and `decodeScene` reads any. What the bytes may say is said
// once, by the reader: the writer reads what it wrote, and refuses what a browser would refuse.
// What the bytes would no longer show it refuses by itself: a member that a scene does not have,
// and a value of another type.

import type { Desc } from "./build.js";
import { SceneError, ViewError, type SceneErrorCode } from "./errors.js";
import type { StartContext } from "./live.js";
import { skippable } from "./ops.js";
import { isOriginPath } from "./url.js";
import { ByteReader, ByteWriter, utf8 } from "./wire.js";

/** The version of the form this package writes, and the highest it reads. */
export const SCENE_VERSION = 1;

/** The limits of the form (`docs/SCENE.md`, section 5), the same for every writer and reader. */
export const SCENE_LIMITS = Object.freeze({
  /** Bytes of a scene. */
  sceneBytes: 1 << 20,
  /** Lights, of all kinds. */
  lights: 64,
  models: 1024,
  /** Bytes of a model's `id`. */
  idBytes: 1024,
  /** Bytes of a model's `src`. */
  srcBytes: 8192,
  /** Bytes of a shader's `source`. */
  sourceBytes: 65_536,
});

// ---- a scene ------------------------------------------------------------------------------

/** Three numbers: `x`, `y`, `z`. */
export type Vec3 = readonly [number, number, number];
/** Four numbers. */
export type Vec4 = readonly [number, number, number, number];
/** A color of a scene: red, green and blue, each linear and from 0 to 1, and alpha, where 1 (when it is left out) is opaque. */
export type SceneColor = Vec3 | Vec4;

/**
 * A 3D scene. Positions and distances are in meters, angles in degrees, and +Y is up, as in glTF.
 * What may be left out says what it is then.
 */
export interface Scene {
  readonly camera: SceneCamera;
  /** None. */
  readonly lights?: readonly SceneLight[];
  /** None. */
  readonly models?: readonly SceneModel[];
  /** The color where nothing is drawn. None: what is behind the scene shows. */
  readonly background?: SceneColor | null;
  /** Drawn over the whole surface, behind the models. None. */
  readonly shader?: SceneShader | null;
}

interface CameraPlace {
  /** How far away what it shows begins. 0.1. */
  readonly near?: number;
  /** How far away what it shows ends. 1000. */
  readonly far?: number;
  /** Where it is. 0, 0, 5. */
  readonly eye?: Vec3;
  /** The point it looks at. 0, 0, 0. */
  readonly target?: Vec3;
  /** Which way is up, best with length 1. 0, 1, 0. */
  readonly up?: Vec3;
  /** Lets the user turn it around its target and move it nearer and farther. None: it stays where it is. */
  readonly orbit?: SceneOrbit | null;
}

/** The camera: with perspective and the vertical angle it sees (`fov_y`), or without and the height it sees (`height`). */
export type SceneCamera = CameraPlace & ({ readonly fov_y: number; readonly height?: undefined } | { readonly height: number; readonly fov_y?: undefined });

/** How the user moves the camera around its target. */
export interface SceneOrbit {
  /** The nearest it comes to its target. 0.5. */
  readonly min?: number;
  /** The farthest it goes from it. 50. */
  readonly max?: number;
  /** How many degrees a second it turns by itself when nobody moves it, of either sign. 0. */
  readonly auto_rotate?: number;
  /** Whether the user may move the target too. Yes. */
  readonly pan?: boolean;
}

interface Lit {
  /** White. */
  readonly color?: SceneColor;
  /** Lux for a directional light, candela for a point or a spot light, a factor for ambient light. */
  readonly intensity: number;
}

/** A light: from everywhere, from one direction, from a point, or a cone from a point. */
export type SceneLight =
  | (Lit & { readonly kind: "ambient" })
  | (Lit & {
      readonly kind: "directional";
      /** The way the light travels, best with length 1. */
      readonly direction: Vec3;
    })
  | (Lit & {
      readonly kind: "point";
      readonly position: Vec3;
      /** How far away it has faded out; 0 for no such distance. 20. */
      readonly range?: number;
    })
  | (Lit & {
      readonly kind: "spot";
      readonly position: Vec3;
      /** The way the light in its middle travels, best with length 1. */
      readonly direction: Vec3;
      /** How far away it has faded out; 0 for no such distance. 20. */
      readonly range?: number;
      /** The angle from the middle where it starts to fall off. */
      readonly inner: number;
      /** The angle from the middle where it ends. */
      readonly outer: number;
    });

/** A model: a glTF binary (`.glb`) and where it is. */
export interface SceneModel {
  /** Its name in the scene, which a pick reports. */
  readonly id: string;
  /** The address of its file: a path on the page's own origin (`/models/chair.glb`). */
  readonly src: string;
  /** Where it is. 0, 0, 0. */
  readonly translation?: Vec3;
  /** A quaternion `x, y, z, w`. 0, 0, 0, 1. */
  readonly rotation?: Vec4;
  /** One number for every axis, or one for each. 1. */
  readonly scale?: number | Vec3;
  /** Whether a click on it is reported. No. */
  readonly pickable?: boolean;
  /** Whether it casts shadows. Yes. */
  readonly cast_shadows?: boolean;
}

/** A shader over the whole surface. The browser checks it before it reaches a GPU (`docs/THREE_D.md`). */
export interface SceneShader {
  /** One WGSL `@fragment` function. */
  readonly source: string;
  /** Up to four vectors, which it reads as `rweb.params`. Zeros. */
  readonly params?: readonly Vec4[];
}

// ---- the form -----------------------------------------------------------------------------

/** The tags of the records. An even tag must be understood; a reader passes over an odd one it does not know. */
const RECORD = { camera: 2, light: 4, model: 6, background: 8, shader: 10 } as const;
/** The tags of each record's fields. */
const CAMERA = { fov_y: 2, height: 4, clip: 6, eye: 8, target: 10, up: 12, orbit: 14 } as const;
const LIGHT = { kind: 2, color: 4, intensity: 6, position: 8, direction: 10, range: 12, cone: 14 } as const;
const MODEL = { id: 2, src: 4, translation: 6, rotation: 8, scale: 10, pickable: 12, cast_shadows: 14 } as const;
const SHADER = { source: 2, params: 4 } as const;
/** The kinds of light, by the number of each less 1. */
const LIGHT_KINDS = ["ambient", "directional", "point", "spot"] as const;

type Placed = "position" | "direction" | "range" | "cone";
/** The fields only some kinds of light have, in the order of their tags. */
const PLACED: readonly Placed[] = ["position", "direction", "range", "cone"];
/** Which of them each kind has, and whether it must. */
const LIGHT_HAS: Readonly<Record<SceneLight["kind"], Partial<Record<Placed, "must" | "may">>>> = {
  ambient: {},
  directional: { direction: "must" },
  point: { position: "must", range: "may" },
  spot: { position: "must", direction: "must", range: "may", cone: "must" },
};

/** `n` as the form carries it: a binary32, and a zero without a sign. */
function f32(n: number): number {
  return Math.fround(n) + 0;
}

/** What a field that is left out says. A scene that is read has copies of these: it is its owner's to change. */
const LEFT_OUT = {
  clip: [f32(0.1), 1000],
  eye: [0, 0, 5],
  target: [0, 0, 0],
  up: [0, 1, 0],
  orbit: { min: 0.5, max: 50, auto_rotate: 0, pan: true },
  color: [1, 1, 1],
  range: 20,
  translation: [0, 0, 0],
  rotation: [0, 0, 0, 1],
} as const;

const same = (a: readonly number[], b: readonly number[]) => a.length === b.length && a.every((n, i) => n === b[i]);

// ---- writing ------------------------------------------------------------------------------

/** The members of each object of a scene (`docs/SCENE.md`, section 7). Those of a light are one list: which of them its kind has is the reader's to say. */
const MEMBERS = {
  "a scene": ["camera", "lights", "models", "background", "shader"],
  "a camera": ["fov_y", "height", "near", "far", "eye", "target", "up", "orbit"],
  "an orbit": ["min", "max", "auto_rotate", "pan"],
  "a light": ["kind", "color", "intensity", "position", "direction", "range", "inner", "outer"],
  "a model": ["id", "src", "translation", "rotation", "scale", "pickable", "cast_shadows"],
  "a shader": ["source", "params"],
} as const;

/** What an author gave, for a message. */
function given(v: unknown): string {
  if (typeof v === "string") return JSON.stringify(v.length > 40 ? `${v.slice(0, 40)}…` : v);
  if (Array.isArray(v)) return `a list of ${v.length}`;
  if (typeof v === "object" && v !== null) return "an object";
  return typeof v === "function" ? "a function" : String(v);
}

/** A scene's bytes, record by record. What a scene does not say is left out, for its reader to miss. */
class SceneWriter {
  private readonly out = new ByteWriter(1024).uleb(SCENE_VERSION);
  private fields = new ByteWriter(256);
  private part: string = PART.scene;

  /** A record: the fields `write` writes. */
  record(tag: number, part: string, write: () => void): void {
    this.part = part;
    this.fields = new ByteWriter(256);
    write();
    const payload = this.fields.finish();
    this.out.uleb(tag).uleb(payload.length).bytes(payload);
    this.part = PART.scene;
  }

  refuse(code: SceneErrorCode, text: string): SceneError {
    return new SceneError(code, this.part, text);
  }

  /** That the member `name` was given a value of another type. */
  wrong(name: string, takes: string, value: unknown): SceneError {
    return this.refuse("bad_value", `\`${name}\` takes ${takes}, not ${given(value)}`);
  }

  /**
   * `value`, which must be `what`: an object, with no member that `what` does not have. In a function
   * without a return type the compiler does not see one, and dropped it would be a scene with other values.
   */
  object<T extends object>(what: keyof typeof MEMBERS, value: T): T {
    if (typeof value !== "object" || value === null || Array.isArray(value)) throw this.refuse("bad_value", `${what} is an object, not ${given(value)}`);
    const names: readonly string[] = MEMBERS[what];
    for (const [name, v] of Object.entries(value)) {
      if (v !== undefined && !names.includes(name)) throw this.refuse("unknown_field", `${what} has no \`${name}\`: it has ${names.map((n) => `\`${n}\``).join(", ")}`);
    }
    return value;
  }

  /** The entries of `list`. A hole is one that is `undefined`: it is refused as such, and never moves those after it. */
  entries<T>(name: string, list: readonly T[]): readonly T[] {
    if (!Array.isArray(list)) throw this.wrong(name, "a list", list);
    return Array.from<T>(list);
  }

  /** `n` as the form carries it. It must be a number already: rounding makes one of `null` and of `"1"` too. */
  number(name: string, n: number, takes = "a number"): number {
    if (typeof n !== "number") throw this.wrong(name, takes, n);
    return f32(n);
  }

  list(name: string, list: readonly number[]): readonly number[] {
    return this.entries(name, list).map((n) => this.number(name, n, "only numbers"));
  }

  boolean(name: string, flag: boolean): boolean {
    if (typeof flag !== "boolean") throw this.wrong(name, "a boolean", flag);
    return flag;
  }

  /** Numbers as the form carries them, alone: a background is a record without fields. */
  plain(numbers: readonly number[]): void {
    for (const n of numbers) this.fields.f32le(n);
  }

  /** A field of numbers as the form carries them, unless they are what it says when it is left out. */
  field(tag: number, numbers: readonly number[], leftOut?: readonly number[]): void {
    if (leftOut !== undefined && same(numbers, leftOut)) return;
    this.fields.uleb(tag).uleb(4 * numbers.length);
    this.plain(numbers);
  }

  /** The member `name` as a field of one number, if it is there. */
  one(tag: number, name: string, n: number | undefined, leftOut?: number): void {
    if (n !== undefined) this.field(tag, [this.number(name, n)], leftOut === undefined ? undefined : [leftOut]);
  }

  /** The member `name` as a field of numbers, if it is there. */
  numbers(tag: number, name: string, list: readonly number[] | undefined, leftOut?: readonly number[]): void {
    if (list !== undefined) this.field(tag, this.list(name, list), leftOut);
  }

  /** A field of one byte or a few. */
  bytes(tag: number, bytes: Uint8Array): void {
    this.fields.uleb(tag).uleb(bytes.length).bytes(bytes);
  }

  flag(tag: number, name: string, flag: boolean | undefined, leftOut: boolean): void {
    if (flag !== undefined && this.boolean(name, flag) !== leftOut) this.bytes(tag, new Uint8Array([flag ? 1 : 0]));
  }

  text(tag: number, name: string, text: string | undefined): void {
    if (text === undefined) return;
    if (typeof text !== "string") throw this.wrong(name, "a string", text);
    if (!text.isWellFormed()) throw this.refuse("invalid_utf8", `\`${name}\` holds a lone surrogate, which UTF-8 cannot carry`);
    this.bytes(tag, utf8(text));
  }

  finish(): Uint8Array {
    return this.out.finish();
  }
}

/** The numbers of a color as they are written: its alpha only when it is not opaque. */
function colorNumbers(color: readonly number[]): readonly number[] {
  return color.length === 4 && color[3] === 1 ? color.slice(0, 3) : color;
}

function writeCamera(w: SceneWriter, camera: SceneCamera): void {
  const { fov_y, height, near = LEFT_OUT.clip[0], far = LEFT_OUT.clip[1], eye, target, up, orbit } = w.object("a camera", camera);
  w.one(CAMERA.fov_y, "fov_y", fov_y);
  w.one(CAMERA.height, "height", height);
  w.field(CAMERA.clip, [w.number("near", near), w.number("far", far)], LEFT_OUT.clip);
  w.numbers(CAMERA.eye, "eye", eye, LEFT_OUT.eye);
  w.numbers(CAMERA.target, "target", target, LEFT_OUT.target);
  w.numbers(CAMERA.up, "up", up, LEFT_OUT.up);
  if (orbit === undefined || orbit === null) return;
  const { min = LEFT_OUT.orbit.min, max = LEFT_OUT.orbit.max, auto_rotate = LEFT_OUT.orbit.auto_rotate, pan = LEFT_OUT.orbit.pan } = w.object("an orbit", orbit);
  w.bytes(CAMERA.orbit, new ByteWriter().f32le(w.number("min", min)).f32le(w.number("max", max)).f32le(w.number("auto_rotate", auto_rotate)).u8(w.boolean("pan", pan) ? 1 : 0).finish());
}

function writeLight(w: SceneWriter, light: SceneLight): void {
  // Whatever it says, also what its kind does not have: its reader says that it may not.
  const { kind, color, intensity, position, direction, range, inner, outer } = w.object("a light", light) as Lit & { kind: SceneLight["kind"]; position?: Vec3; direction?: Vec3; range?: number; inner?: number; outer?: number };
  const number = LIGHT_KINDS.indexOf(kind) + 1;
  if (number > 0) w.bytes(LIGHT.kind, new Uint8Array([number]));
  else if (kind !== undefined) throw w.refuse("unknown_light", `${given(kind)} is no kind of light`);
  if (color !== undefined) w.field(LIGHT.color, colorNumbers(w.list("color", color)), LEFT_OUT.color);
  w.one(LIGHT.intensity, "intensity", intensity);
  w.numbers(LIGHT.position, "position", position);
  w.numbers(LIGHT.direction, "direction", direction);
  w.one(LIGHT.range, "range", range, LIGHT_HAS[kind]?.range === undefined ? undefined : LEFT_OUT.range);
  const angle = (name: string, n: number | undefined) => (n === undefined ? NaN : w.number(name, n));
  if (inner !== undefined || outer !== undefined) w.field(LIGHT.cone, [angle("inner", inner), angle("outer", outer)]);
}

function writeModel(w: SceneWriter, model: SceneModel): void {
  const { id, src, translation, rotation, scale = 1, pickable, cast_shadows } = w.object("a model", model);
  w.text(MODEL.id, "id", id);
  w.text(MODEL.src, "src", src);
  w.numbers(MODEL.translation, "translation", translation, LEFT_OUT.translation);
  w.numbers(MODEL.rotation, "rotation", rotation, LEFT_OUT.rotation);
  if (typeof scale !== "number" && !(Array.isArray(scale) && scale.length === 3)) throw w.wrong("scale", "a number or a list of 3", scale);
  const axes = typeof scale === "number" ? [f32(scale)] : w.list("scale", scale);
  w.field(MODEL.scale, axes.every((n) => n === axes[0]) ? axes.slice(0, 1) : axes, [1]);
  w.flag(MODEL.pickable, "pickable", pickable, false);
  w.flag(MODEL.cast_shadows, "cast_shadows", cast_shadows, true);
}

function writeShader(w: SceneWriter, shader: SceneShader): void {
  const { source, params = [] } = w.object("a shader", shader);
  w.text(SHADER.source, "source", source);
  const vectors = w.entries("params", params).map((p) => {
    if (!Array.isArray(p) || p.length !== 4) throw w.wrong("params", "lists of 4 numbers", p);
    return w.list("params", p);
  });
  const last = vectors.findLastIndex((p) => p.some((n) => n !== 0));
  if (last >= 0) w.field(SHADER.params, vectors.slice(0, last + 1).flat());
}

const PART = {
  scene: "the scene",
  camera: "the camera",
  light: (i: number) => `lights[${i}]`,
  model: (i: number) => `models[${i}]`,
  background: "the background",
  shader: "the shader",
} as const;

/**
 * The one encoding of `scene`: equal scenes have equal bytes. A scene that a reader would refuse has
 * none, and is refused with the reader's own `SceneError`. Numbers are rounded to binary32 first.
 * What its bytes could not show is refused too: a value of another type (`bad_value`), and a member
 * that a scene does not have (`unknown_field`). One that is `undefined` is left out.
 */
export function encodeScene(scene: Scene): Uint8Array {
  const w = new SceneWriter();
  const { camera, lights = [], models = [], background, shader } = w.object("a scene", scene);
  if (camera !== undefined) w.record(RECORD.camera, PART.camera, () => writeCamera(w, camera));
  w.entries("lights", lights).forEach((light, i) => w.record(RECORD.light, PART.light(i), () => writeLight(w, light)));
  w.entries("models", models).forEach((model, i) => w.record(RECORD.model, PART.model(i), () => writeModel(w, model)));
  if (background !== undefined && background !== null) w.record(RECORD.background, PART.background, () => w.plain(colorNumbers(w.list("color", background))));
  if (shader !== undefined && shader !== null) w.record(RECORD.shader, PART.shader, () => writeShader(w, shader));
  const bytes = w.finish();
  decodeScene(bytes);
  return bytes;
}

// ---- reading ------------------------------------------------------------------------------

/** A record, or a field of one: its tag and where that is, and what it holds. */
interface Item {
  readonly tag: number;
  readonly at: number;
  readonly value: ByteReader;
}

/** The next record of a scene, or field of a record. */
function item(r: ByteReader): Item {
  const at = r.offset;
  const tag = r.uleb();
  return { tag, at, value: r.sized() };
}

const vec3 = (n: number[]) => n as unknown as Vec3;

/** Reads a scene, whose bytes are hostile: each length is checked before what it is the length of. */
class SceneReader {
  /** The part that is being read. */
  part: string = PART.scene;

  refuse(code: SceneErrorCode, text: string, offset: number): SceneError {
    return new SceneError(code, this.part, text, offset);
  }

  /** The fields of `record`, in ascending order of their tags. `there` gets where each was that has a name in `names`. */
  private *fields(record: Item, names: Readonly<Record<string, number>>, there: Map<string, number>): Generator<Item, void, void> {
    const byTag = new Map(Object.entries(names).map(([name, tag]) => [tag, name]));
    let last = -1;
    while (record.value.left > 0) {
      const f = item(record.value);
      if (f.tag <= last) throw this.refuse("fields_out_of_order", `field ${f.tag} is out of order`, f.at);
      last = f.tag;
      const name = byTag.get(f.tag);
      if (name !== undefined) {
        yield f;
        there.set(name, f.at);
      } else if (!skippable(f.tag)) throw this.refuse("unknown_field", `field ${f.tag} is not known and must be understood`, f.at);
    }
  }

  private missing(record: Item, field: string): SceneError {
    return this.refuse("missing_field", `\`${field}\` is missing`, record.at);
  }

  /** All of `v` as `n` numbers, or as many as one of `n`; `ok` says whether the field may be them. */
  private numbers(v: ByteReader, field: string, n: number | readonly number[], ok: (numbers: readonly number[]) => boolean = () => true): number[] {
    const at = v.offset;
    if (![n].flat().includes(v.left / 4)) throw this.shape(field, at);
    const out: number[] = [];
    while (v.left > 0) out.push(this.number(v, field));
    if (!ok(out)) throw this.refuse("out_of_range", `\`${field}\` is out of its range`, at);
    return out;
  }

  private shape(field: string, at: number): SceneError {
    return this.refuse("bad_value", `\`${field}\` does not have the shape it must`, at);
  }

  private number(v: ByteReader, field: string): number {
    const at = v.offset;
    const n = v.f32le();
    if (!Number.isFinite(n)) throw this.refuse("not_finite", `\`${field}\` holds a number that is not finite`, at);
    if (Object.is(n, -0)) throw this.refuse("negative_zero", `\`${field}\` holds a negative zero`, at);
    return n;
  }

  /** All of `v` as `n` numbers that are not all zero. */
  private vector(v: ByteReader, field: string, n: number): number[] {
    const at = v.offset;
    const out = this.numbers(v, field, n);
    if (out.every((x) => x === 0)) throw this.refuse("zero_vector", `\`${field}\` is all zeros`, at);
    return out;
  }

  private color(v: ByteReader, field: string): Vec4 {
    const [r, g, b, a = 1] = this.numbers(v, field, [3, 4], (c) => c.every((x) => x >= 0 && x <= 1));
    return [r!, g!, b!, a];
  }

  /** The next byte of `v` as a flag. */
  private flag(v: ByteReader, field: string): boolean {
    const at = v.offset;
    const byte = v.u8();
    if (byte > 1) throw this.shape(field, at);
    return byte === 1;
  }

  private onlyFlag(v: ByteReader, field: string): boolean {
    if (v.left !== 1) throw this.shape(field, v.offset);
    return this.flag(v, field);
  }

  private text(v: ByteReader, field: string, limit: number): string {
    if (v.left > limit) throw this.refuse("too_long", `\`${field}\` has ${v.left} bytes, over the limit of ${limit}`, v.offset);
    return v.text();
  }

  camera(record: Item): SceneCamera {
    const there = new Map<string, number>();
    let sees = 0;
    let [near, far]: readonly number[] = LEFT_OUT.clip;
    let [eye, target, up]: Vec3[] = [[...LEFT_OUT.eye], [...LEFT_OUT.target], [...LEFT_OUT.up]];
    let orbit: SceneOrbit | null = null;
    for (const { tag, value: v } of this.fields(record, CAMERA, there)) {
      if (tag === CAMERA.fov_y) sees = this.numbers(v, "fov_y", 1, ([d]) => d! > 0 && d! < 180)[0]!;
      else if (tag === CAMERA.height) sees = this.numbers(v, "height", 1, ([h]) => h! > 0)[0]!;
      else if (tag === CAMERA.clip) [near, far] = this.numbers(v, "clip", 2, ([near, far]) => near! > 0 && far! > near!);
      else if (tag === CAMERA.eye) eye = vec3(this.numbers(v, "eye", 3));
      else if (tag === CAMERA.target) target = vec3(this.numbers(v, "target", 3));
      else if (tag === CAMERA.up) up = vec3(this.vector(v, "up", 3));
      else orbit = this.orbit(v);
    }
    const height = there.get("height");
    if (!there.has("fov_y") && height === undefined) throw this.missing(record, "fov_y");
    if (there.has("fov_y") && height !== undefined) throw this.refuse("misplaced_field", "a camera with a `fov_y` has no `height`", height);
    if (same(eye!, target!)) throw this.refuse("eye_on_target", "`eye` and `target` are the same point", record.at);
    const place = { near: near!, far: far!, eye: eye!, target: target!, up: up!, orbit };
    return height === undefined ? { fov_y: sees, ...place } : { height: sees, ...place };
  }

  /** Three numbers and then a flag. */
  private orbit(v: ByteReader): SceneOrbit {
    const at = v.offset;
    if (v.left !== 13) throw this.shape("orbit", at);
    const [min, max, auto_rotate] = [this.number(v, "orbit"), this.number(v, "orbit"), this.number(v, "orbit")];
    const pan = this.flag(v, "orbit");
    if (min < 0 || max < min || max === 0) throw this.refuse("out_of_range", "`orbit` is out of its range", at);
    return { min, max, auto_rotate, pan };
  }

  light(record: Item): SceneLight {
    const there = new Map<string, number>();
    let kind: SceneLight["kind"] | undefined;
    let color: Vec4 = [1, 1, 1, 1];
    let intensity = 0;
    const has: { position?: Vec3; direction?: Vec3; range?: number; inner?: number; outer?: number } = {};
    for (const { tag, value: v } of this.fields(record, LIGHT, there)) {
      if (tag === LIGHT.kind) {
        const at = v.offset;
        const n = v.uleb();
        if (v.left > 0) throw this.shape("kind", at);
        kind = LIGHT_KINDS[n - 1];
        if (kind === undefined) throw this.refuse("unknown_light", `${n} is no kind of light`, at);
      } else if (tag === LIGHT.color) color = this.color(v, "color");
      else if (tag === LIGHT.intensity) intensity = this.numbers(v, "intensity", 1, ([i]) => i! >= 0)[0]!;
      else if (tag === LIGHT.position) has.position = vec3(this.numbers(v, "position", 3));
      else if (tag === LIGHT.direction) has.direction = vec3(this.vector(v, "direction", 3));
      else if (tag === LIGHT.range) has.range = this.numbers(v, "range", 1, ([r]) => r! >= 0)[0]!;
      else [has.inner, has.outer] = this.numbers(v, "cone", 2, ([inner, outer]) => inner! >= 0 && outer! >= inner! && outer! <= 90) as [number, number];
    }
    if (kind === undefined) throw this.missing(record, "kind");
    if (!there.has("intensity")) throw this.missing(record, "intensity");
    for (const field of PLACED) {
      const due = LIGHT_HAS[kind][field];
      const at = there.get(field);
      if (due === undefined && at !== undefined) throw this.refuse("misplaced_field", `a light that is \`${kind}\` has no \`${field}\``, at);
      if (due === "must" && at === undefined) throw this.missing(record, field);
      if (due === "may" && at === undefined) has.range = LEFT_OUT.range;
    }
    // It has what its kind has, which is what the table says.
    return { kind, color, intensity, ...has } as SceneLight;
  }

  model(record: Item): SceneModel {
    const there = new Map<string, number>();
    let [id, src] = ["", ""];
    let translation: Vec3 = [...LEFT_OUT.translation];
    let rotation: Vec4 = [...LEFT_OUT.rotation];
    let scale: Vec3 = [1, 1, 1];
    let [pickable, cast_shadows] = [false, true];
    for (const { tag, value: v } of this.fields(record, MODEL, there)) {
      if (tag === MODEL.id) id = this.text(v, "id", SCENE_LIMITS.idBytes);
      else if (tag === MODEL.src) {
        const at = v.offset;
        src = this.text(v, "src", SCENE_LIMITS.srcBytes);
        if (!isOriginPath(src)) throw this.refuse("bad_address", "`src` is not a path on the page's origin (`/models/a.glb`)", at);
      } else if (tag === MODEL.translation) translation = vec3(this.numbers(v, "translation", 3));
      else if (tag === MODEL.rotation) rotation = this.vector(v, "rotation", 4) as unknown as Vec4;
      else if (tag === MODEL.scale) {
        const [x, y = x, z = x] = this.numbers(v, "scale", [1, 3]);
        scale = [x!, y!, z!];
      } else if (tag === MODEL.pickable) pickable = this.onlyFlag(v, "pickable");
      else cast_shadows = this.onlyFlag(v, "cast_shadows");
    }
    for (const field of ["id", "src"]) if (!there.has(field)) throw this.missing(record, field);
    return { id, src, translation, rotation, scale, pickable, cast_shadows };
  }

  shader(record: Item): SceneShader {
    const there = new Map<string, number>();
    let source = "";
    const params = Array.from({ length: 16 }, () => 0);
    for (const { tag, value: v } of this.fields(record, SHADER, there)) {
      if (tag === SHADER.source) source = this.text(v, "source", SCENE_LIMITS.sourceBytes);
      else this.numbers(v, "params", [4, 8, 12, 16]).forEach((n, i) => (params[i] = n));
    }
    if (!there.has("source")) throw this.missing(record, "source");
    return { source, params: [0, 4, 8, 12].map((i) => params.slice(i, i + 4) as unknown as Vec4) };
  }

  scene(bytes: Uint8Array): Required<Scene> {
    if (bytes.length > SCENE_LIMITS.sceneBytes) throw this.refuse("scene_too_large", `${bytes.length} bytes are over the limit of ${SCENE_LIMITS.sceneBytes} for a scene`, 0);
    const r = new ByteReader(bytes);
    const version = r.uleb();
    if (version !== SCENE_VERSION) throw this.refuse("unsupported_version", `version ${version} is not supported (this side reads up to ${SCENE_VERSION})`, 0);
    let camera: SceneCamera | undefined;
    const lights: SceneLight[] = [];
    const models: SceneModel[] = [];
    let background: SceneColor | null = null;
    let shader: SceneShader | null = null;
    let last = 0;
    while (r.left > 0) {
      this.part = PART.scene;
      const record = item(r);
      const { tag, at } = record;
      if (tag < last) throw this.refuse("records_out_of_order", `record ${tag} is out of order`, at);
      if (tag === last && (tag === RECORD.camera || tag === RECORD.background || tag === RECORD.shader)) throw this.refuse("duplicate_record", `record ${tag} is there twice`, at);
      last = tag;
      if (tag === RECORD.camera) {
        this.part = PART.camera;
        camera = this.camera(record);
      } else if (tag === RECORD.light) {
        if (lights.length === SCENE_LIMITS.lights) throw this.refuse("too_many_lights", `more than ${SCENE_LIMITS.lights} lights`, at);
        this.part = PART.light(lights.length);
        lights.push(this.light(record));
      } else if (tag === RECORD.model) {
        if (models.length === SCENE_LIMITS.models) throw this.refuse("too_many_models", `more than ${SCENE_LIMITS.models} models`, at);
        this.part = PART.model(models.length);
        models.push(this.model(record));
      } else if (tag === RECORD.background) {
        this.part = PART.background;
        background = this.color(record.value, "color");
      } else if (tag === RECORD.shader) {
        this.part = PART.shader;
        shader = this.shader(record);
      } else if (!skippable(tag)) throw this.refuse("unknown_record", `record ${tag} is not known and must be understood`, at);
    }
    this.part = PART.scene;
    if (camera === undefined) throw this.refuse("missing_camera", "there is no camera", r.offset);
    return { camera, lights, models, background, shader };
  }
}

/** The scene that all of `bytes` are, with every value said that its bytes leave out. Anything else is a `SceneError`: never a guess, nor a part of a scene. */
export function decodeScene(bytes: Uint8Array): Required<Scene> {
  const reader = new SceneReader();
  try {
    return reader.scene(bytes);
  } catch (err) {
    // The bytes themselves: an integer, a length or a text, in the part that was being read. Its codes are the form's.
    if (err instanceof ViewError) throw reader.refuse(err.code as SceneErrorCode, err.text, err.offset ?? 0);
    throw err;
  }
}

// ---- a page -------------------------------------------------------------------------------

/** A page that shows a 3D scene: its route pattern, its scene, and the same in words. It has no logic, no state here and no script in an ordinary browser. */
export interface ScenePage {
  readonly route: string;
  readonly start?: undefined;
  readonly render?: undefined;
  readonly content?: undefined;
  /** It asks for none: nothing of it runs. */
  readonly capabilities?: undefined;
  /**
   * What a browser that draws scenes gets, called once per request; it may wait for what it needs.
   * A `LoadError` or a `Refusal` it throws is the answer; anything else, and a scene that a reader
   * would refuse, is a failure of the page, which is logged.
   */
  scene(ctx: StartContext): Scene | Promise<Scene>;
  /**
   * What everybody else gets, as the `content` of a page that is read: an `article` that says what
   * the scene shows. It is the page in an ordinary browser, as Markdown, and in a browser that does
   * not read this form of a scene.
   */
  describe(ctx: StartContext): Desc | Promise<Desc>;
}

/** `page` as a page that shows a scene. */
export function scenePage(page: ScenePage): ScenePage {
  return page;
}
