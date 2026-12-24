// A 3D scene (`docs/SCENE.md`): the vectors every implementation shares, both ways, what of an
// author's scene is written, and a page that shows one, in each form it is asked for in.

import assert from "node:assert/strict";
import * as fs from "node:fs";
import { test } from "node:test";

import type { Desc } from "../src/build.js";
import { contentPage } from "../src/article.js";
import { article, box, paragraph, text } from "../src/elements.js";
import { LoadError, Refusal, SceneError, SiteError } from "../src/errors.js";
import { FLAGS, KIND } from "../src/frames.js";
import { livePage } from "../src/live.js";
import { askedScene } from "../src/protocol.js";
import type { Answer } from "../src/request.js";
import { decodeScene, encodeScene, SCENE_LIMITS, SCENE_VERSION, scenePage, type Scene, type SceneCamera, type SceneLight, type SceneModel, type ScenePage } from "../src/scene.js";
import { ShellAssets } from "../src/shell.js";
import { Site } from "../src/site.js";
import { isOriginPath } from "../src/url.js";
import { toHex } from "../src/wire.js";
import { decodeStream } from "./client.js";
import { SCENE_ROWS } from "./paths.js";

interface Taken {
  readonly name: string;
  readonly bytes: string;
  /** What follows `bytes`, over and over. */
  readonly repeat?: { readonly bytes: string; readonly times: number };
}

interface Refused extends Taken {
  readonly offset: number;
  readonly code: string;
}

const rows = JSON.parse(fs.readFileSync(SCENE_ROWS, "utf8")) as {
  version: number;
  limits: Record<string, number>;
  scenes: { name: string; scene: Scene; bytes: string }[];
  written: { name: string; scene: Scene; bytes: string }[];
  read: { name: string; scene: Scene; bytes: string }[];
  taken: Taken[];
  refused: Refused[];
  unwritten: { name: string; scene: Scene; code: string }[];
};

const bytes = (hex: string) => new Uint8Array(Buffer.from(hex, "hex"));

/** All the bytes of a row, those that are repeated among them. */
const whole = ({ bytes: hex, repeat }: Taken) => bytes(hex + (repeat === undefined ? "" : repeat.bytes.repeat(repeat.times)));

/** `value` with each number as the binary32 that the format carries. */
function rounded(value: unknown): unknown {
  if (typeof value === "number") return Math.fround(value);
  if (Array.isArray(value)) return value.map(rounded);
  if (value === null || typeof value !== "object") return value;
  return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, rounded(v)]));
}

/** What `f` is refused with. */
function refusal(f: () => unknown): SceneError {
  try {
    f();
  } catch (err) {
    assert.ok(err instanceof SceneError, `a SceneError, not ${String(err)}`);
    return err;
  }
  assert.fail("it is not refused");
}

test("the vectors: each scene and its bytes", () => {
  assert.equal(SCENE_VERSION, rows.version);
  const { sceneBytes, lights, models, idBytes, srcBytes, sourceBytes } = SCENE_LIMITS;
  assert.deepEqual({ scene_bytes: sceneBytes, lights, models, id_bytes: idBytes, src_bytes: srcBytes, source_bytes: sourceBytes }, rows.limits);
  assert.ok(rows.scenes.length > 0 && rows.written.length > 0 && rows.read.length > 0 && rows.taken.length > 0);
  for (const { name, scene, bytes: hex } of rows.scenes) {
    assert.equal(toHex(encodeScene(scene)), hex, name);
    assert.deepEqual(decodeScene(bytes(hex)), rounded(scene), name);
  }
  // Numbers wider than the format's, which are rounded before anything is asked of them.
  for (const { name, scene, bytes: hex } of rows.written) {
    assert.equal(toHex(encodeScene(scene)), hex, name);
    assert.equal(toHex(encodeScene(decodeScene(bytes(hex)))), hex, name);
  }
  // What a reader takes and no writer writes.
  for (const { name, scene, bytes: hex } of rows.read) {
    const read = decodeScene(bytes(hex));
    assert.deepEqual(read, rounded(scene), name);
    assert.notEqual(toHex(encodeScene(read)), hex, name);
    assert.deepEqual(decodeScene(encodeScene(read)), read, name);
  }
  // As much as each limit allows, which a writer takes too.
  for (const row of rows.taken) {
    const read = decodeScene(whole(row));
    assert.deepEqual(decodeScene(encodeScene(read)), read, row.name);
  }
});

test("the vectors: what is refused, and where", () => {
  assert.ok(rows.refused.length > 0);
  for (const row of rows.refused) {
    const err = refusal(() => decodeScene(whole(row)));
    assert.deepEqual([err.code, err.offset], [row.code, row.offset], `${row.name}: ${err.message}`);
  }
});

test("the vectors: scenes that are not written", () => {
  assert.ok(rows.unwritten.length > 0);
  for (const { name, scene, code } of rows.unwritten) assert.equal(refusal(() => encodeScene(scene)).code, code, name);
});

test("every start of a scene is a scene or refused, and nothing else is thrown", () => {
  const whole = bytes(rows.scenes.reduce((a, b) => (a.bytes.length > b.bytes.length ? a : b)).bytes);
  for (let n = 0; n < whole.length; n++) {
    try {
      const read = decodeScene(whole.subarray(0, n));
      assert.deepEqual(decodeScene(encodeScene(read)), read);
    } catch (err) {
      assert.ok(err instanceof SceneError && err.offset !== undefined && err.offset <= n, String(err));
    }
  }
});

const camera: SceneCamera = { fov_y: 45 };
const chair: SceneModel = { id: "chair", src: "/models/chair.glb" };

test("a scene that leaves something out says what a scene that says it does", () => {
  const short: Scene = {
    camera: { fov_y: 45, orbit: {} },
    lights: [{ kind: "ambient", intensity: 1 }, { kind: "point", position: [0, 1, 0], intensity: 2 }],
    models: [chair, { ...chair, id: "stool", scale: 0.5 }],
    shader: { source: "s" },
  };
  const placed = { translation: [0, 0, 0], rotation: [0, 0, 0, 1], pickable: false, cast_shadows: true } as const;
  const long: Scene = {
    camera: { fov_y: 45, near: 0.1, far: 1000, eye: [0, 0, 5], target: [-0, 0, 0], up: [0, 1, 0], orbit: { min: 0.5, max: 50, auto_rotate: 0, pan: true } },
    lights: [
      { kind: "ambient", color: [1, 1, 1, 1], intensity: 1 },
      { kind: "point", color: [1, 1, 1], position: [0, 1, 0], range: 20, intensity: 2 },
    ],
    models: [
      { ...chair, ...placed, scale: [1, 1, 1] },
      { ...chair, ...placed, id: "stool", scale: [0.5, 0.5, 0.5] },
    ],
    background: null,
    shader: { source: "s", params: [[0, 0, 0, 0], [0, 0, -0, 0]] },
  };
  assert.equal(toHex(encodeScene(short)), toHex(encodeScene(long)));
  assert.deepEqual(decodeScene(encodeScene(short)), rounded({ ...long, lights: long.lights!.map((l) => ({ ...l, color: [1, 1, 1, 1] })), camera: { ...long.camera, target: [0, 0, 0] }, shader: { source: "s", params: Array(4).fill([0, 0, 0, 0]) } }));
});

test("a member that is undefined is one left out", () => {
  // As in `pan: options.pan`, which compiles for a page without `exactOptionalPropertyTypes`.
  const none = (...names: string[]) => Object.fromEntries(names.map((name) => [name, undefined]));
  const light = { kind: "point", position: [0, 1, 0], intensity: 2 } as const;
  const said: Scene = { camera: { fov_y: 45, orbit: {} }, lights: [light], models: [chair], shader: { source: "s" } };
  const passedOn = {
    camera: { ...none("height", "near", "far", "eye", "target", "up"), fov_y: 45, orbit: none("min", "max", "auto_rotate", "pan") },
    lights: [{ ...none("color", "direction", "range", "inner", "outer"), ...light }],
    models: [{ ...none("translation", "rotation", "scale", "pickable", "cast_shadows"), ...chair }],
    background: undefined,
    shader: { source: "s", params: undefined },
  };
  assert.equal(toHex(encodeScene(passedOn as unknown as Scene)), toHex(encodeScene(said)));
  assert.deepEqual(decodeScene(encodeScene(said)).camera.orbit, { min: 0.5, max: 50, auto_rotate: 0, pan: true });
  const nothing = { ...none("lights", "models", "background", "shader", "clip"), camera } as unknown as Scene;
  assert.equal(toHex(encodeScene(nothing)), toHex(encodeScene({ camera })));
});

test("a scene that was read is its owner's to change", () => {
  const short: Scene = { camera, lights: [{ kind: "ambient", intensity: 1 }], models: [chair], shader: { source: "" } };
  const [hex, before] = [toHex(encodeScene(short)), structuredClone(decodeScene(encodeScene(short)))];
  const read = decodeScene(encodeScene(short));
  const { eye, target, up } = read.camera;
  const { translation, rotation, scale } = read.models[0]!;
  // Only the compiler keeps a page from this, and a page in JavaScript has none.
  for (const list of [eye, target, up, read.lights[0]!.color, translation, rotation, scale, ...read.shader!.params!] as unknown as number[][]) list.fill(9);
  assert.deepEqual(decodeScene(encodeScene(short)), before);
  assert.equal(toHex(encodeScene(short)), hex);
  assert.notEqual(toHex(encodeScene({ camera: { fov_y: 45, eye: [9, 9, 9], target: [0, 0, 0] } })), toHex(encodeScene({ camera })));
});

test("a number is written as the nearest binary32, and a zero without a sign", () => {
  const at = (x: number): Scene => ({ camera: { fov_y: 45, eye: [x, 1, 5] }, models: [{ ...chair, translation: [x, 1, 0], scale: [1, x, 1] }], background: [x, 0, 0], shader: { source: "", params: [[1, x, 0, 0]] } });
  for (const zero of [-0, 1e-50, -1e-50]) assert.equal(toHex(encodeScene(at(zero))), toHex(encodeScene(at(0))), String(zero));
  assert.equal(toHex(encodeScene(at(0.1))), toHex(encodeScene(at(Math.fround(0.1)))));
  assert.equal(refusal(() => encodeScene(at(1e39))).code, "not_finite");
});

test("what is wrong with an author's scene is said with its part", () => {
  const light = (l: object) => ({ camera, lights: [{ kind: "ambient", intensity: 1 }, l as SceneLight] });
  const model = (m: object) => ({ camera, models: [chair, { ...chair, ...m }] });
  const cases: [Scene, string, string, RegExp][] = [
    [{ camera: {} as SceneCamera }, "missing_field", "the camera", /`fov_y`/],
    [{ camera: { fov_y: 45, height: 2 } as unknown as SceneCamera }, "misplaced_field", "the camera", /`height`/],
    [{ camera: { fov_y: 45, eye: [0, 1] } as unknown as SceneCamera }, "bad_value", "the camera", /`eye`/],
    [{ camera: { fov_y: 45, near: NaN } }, "not_finite", "the camera", /`clip`/],
    [light({ kind: "lamp", intensity: 1 }), "unknown_light", "lights[1]", /kind of light/],
    [light({ kind: "ambient" }), "missing_field", "lights[1]", /`intensity`/],
    [light({ kind: "ambient", intensity: 1, range: 20 }), "misplaced_field", "lights[1]", /`ambient` has no `range`/],
    [light({ kind: "point", intensity: 1, position: [0, 0, 0], direction: [0, 1, 0] }), "misplaced_field", "lights[1]", /`point` has no `direction`/],
    [light({ kind: "spot", intensity: 1, position: [0, 0, 0], direction: [0, 1, 0] }), "missing_field", "lights[1]", /`cone`/],
    [light({ kind: "spot", intensity: 1, position: [0, 0, 0], direction: [0, 1, 0], inner: 10 }), "not_finite", "lights[1]", /`cone`/],
    [model({ id: undefined }), "missing_field", "models[1]", /`id`/],
    [model({ id: "a\ud800" }), "invalid_utf8", "models[1]", /`id`/],
    [model({ src: "//elsewhere.test/a.glb" }), "bad_address", "models[1]", /`src`/],
    [model({ scale: [1, 2] }), "bad_value", "models[1]", /`scale`/],
    [{ camera, background: [2, 0, 0] }, "out_of_range", "the background", /`color`/],
    [{ camera, shader: { source: "", params: Array(5).fill([1, 1, 1, 1]) } }, "bad_value", "the shader", /`params`/],
    [{ camera, shader: { source: "", params: [[1, 1], [1, 1]] as never } }, "bad_value", "the shader", /`params`/],
    [{ camera, shader: { source: "x".repeat(SCENE_LIMITS.sourceBytes + 1) } }, "too_long", "the shader", /`source`/],
    [{ camera, lights: Array(SCENE_LIMITS.lights + 1).fill({ kind: "ambient", intensity: 1 }) }, "too_many_lights", "the scene", /64 lights/],
    [{ camera, models: Array(SCENE_LIMITS.models + 1).fill(chair) }, "too_many_models", "the scene", /1024 models/],
    [{ camera, models: Array(SCENE_LIMITS.models).fill({ id: "i".repeat(1024), src: "/m.glb" }) }, "scene_too_large", "the scene", /1048576/],
  ];
  for (const [scene, code, part, says] of cases) {
    const err = refusal(() => encodeScene(scene));
    assert.deepEqual([err.code, err.part], [code, part], err.message);
    assert.match(err.message, says);
    assert.ok(err.message.startsWith(`${code}: ${part}: `), err.message);
  }
});

/** Asserts that a writer refuses each scene with `code`, and names the part and the member. */
function refused(code: string, cases: readonly (readonly [scene: object | undefined, part: string, says: string])[]) {
  for (const [scene, part, says] of cases) {
    const err = refusal(() => encodeScene(scene as Scene));
    assert.deepEqual([err.code, err.part, err.offset], [code, part, undefined], `${says}: ${err.message}`);
    assert.ok(err.text.includes(says), `${says}: ${err.message}`);
  }
}

test("a member that a scene does not have is refused, not dropped", () => {
  const spot = { kind: "spot", intensity: 1, position: [0, 1, 0], direction: [0, -1, 0] };
  refused("unknown_field", [
    [{ camera, backgroud: [1, 0, 0] }, "the scene", "a scene has no `backgroud`: it has `camera`, `lights`, `models`, `background`, `shader`"],
    // Two names of fields of the form whose numbers are members of their own.
    [{ camera: { fov_y: 45, clip: [1, 100] } }, "the camera", "a camera has no `clip`: it has `fov_y`, `height`, `near`, `far`,"],
    [{ camera, lights: [{ ...spot, cone: [10, 20] }] }, "lights[0]", "a light has no `cone`"],
    [{ camera: { fov_y: 45, orbit: { autoRotate: 8 } } }, "the camera", "an orbit has no `autoRotate`"],
    [{ camera, lights: [{ kind: "ambient", intensity: 1 }, { kind: "ambient", intensity: 1, colour: [1, 0, 0] }] }, "lights[1]", "a light has no `colour`"],
    [{ camera, models: [chair, { ...chair, castShadows: false }] }, "models[1]", "a model has no `castShadows`"],
    [{ camera, models: [{ ...chair, position: null }] }, "models[0]", "a model has no `position`"],
    [{ camera, shader: { source: "", param: [[1, 1, 1, 1]] } }, "the shader", "a shader has no `param`: it has `source`, `params`"],
  ]);
});

test("a value of another type is refused, not made one of its own", () => {
  /** A list that has nothing before `entry`, not even `undefined`. */
  const hole = (entry: unknown) => Object.assign([], { 1: entry });
  const seen = (c: object) => ({ camera: { fov_y: 45, ...c } });
  const lit = (l: object) => ({ camera, lights: [{ kind: "point", position: [0, 1, 0], intensity: 1, ...l }] });
  const shown = (m: object) => ({ camera, models: [{ ...chair, ...m }] });
  const shaded = (params: unknown) => ({ camera, shader: { source: "", params } });
  refused("bad_value", [
    [undefined, "the scene", "a scene is an object, not undefined"],
    [[camera], "the scene", "a scene is an object, not a list of 1"],
    [{ camera: null }, "the camera", "a camera is an object, not null"],
    [seen({ fov_y: "45" }), "the camera", '`fov_y` takes a number, not "45"'],
    [{ camera: { height: null } }, "the camera", "`height` takes a number, not null"],
    [seen({ near: null }), "the camera", "`near` takes"],
    [seen({ far: true }), "the camera", "`far` takes"],
    [seen({ eye: [null, 1, 5] }), "the camera", "`eye` takes only numbers, not null"],
    [seen({ eye: "0 1 5" }), "the camera", '`eye` takes a list, not "0 1 5"'],
    [seen({ target: hole(0) }), "the camera", "`target` takes only numbers, not undefined"],
    [seen({ up: { x: 0, y: 1, z: 0 } }), "the camera", "`up` takes a list, not an object"],
    [seen({ orbit: false }), "the camera", "an orbit is an object, not false"],
    [seen({ orbit: [] }), "the camera", "an orbit is an object, not a list of 0"],
    [seen({ orbit: { min: "3" } }), "the camera", "`min` takes"],
    [seen({ orbit: { max: null } }), "the camera", "`max` takes"],
    [seen({ orbit: { auto_rotate: true } }), "the camera", "`auto_rotate` takes"],
    [seen({ orbit: { pan: 0 } }), "the camera", "`pan` takes a boolean, not 0"],
    [{ camera, lights: null }, "the scene", "`lights` takes a list, not null"],
    [{ camera, lights: [...lit({}).lights, "ambient"] }, "lights[1]", 'a light is an object, not "ambient"'],
    [{ camera, lights: hole(lit({}).lights[0]) }, "lights[0]", "a light is an object, not undefined"],
    [lit({ color: "#fff" }), "lights[0]", '`color` takes a list, not "#fff"'],
    [lit({ color: [1, 1, "1"] }), "lights[0]", '`color` takes only numbers, not "1"'],
    [lit({ intensity: null }), "lights[0]", "`intensity` takes a number, not null"],
    [lit({ intensity: [5] }), "lights[0]", "`intensity` takes a number, not a list of 1"],
    [lit({ position: [0, 1, 1n] }), "lights[0]", "`position` takes only numbers, not 1"],
    [lit({ range: null }), "lights[0]", "`range` takes a number, not null"],
    [lit({ kind: "spot", direction: [0, -1, null] }), "lights[0]", "`direction` takes"],
    [lit({ kind: "spot", direction: [0, -1, 0], inner: null, outer: 20 }), "lights[0]", "`inner` takes"],
    [lit({ kind: "spot", direction: [0, -1, 0], inner: 10, outer: "20" }), "lights[0]", "`outer` takes"],
    [{ camera, models: { chair } }, "the scene", "`models` takes a list, not an object"],
    [{ camera, models: hole(chair) }, "models[0]", "a model is an object, not undefined"],
    [shown({ id: 7 }), "models[0]", "`id` takes a string, not 7"],
    [shown({ src: () => "/a.glb" }), "models[0]", "`src` takes a string, not a function"],
    [shown({ translation: ["1", 0, 0] }), "models[0]", "`translation` takes"],
    [shown({ rotation: [0, 0, 0, true] }), "models[0]", "`rotation` takes"],
    [shown({ scale: null }), "models[0]", "`scale` takes a number or a list of 3, not null"],
    [shown({ scale: [2] }), "models[0]", "`scale` takes a number or a list of 3, not a list of 1"],
    [shown({ scale: [1, 1, null] }), "models[0]", "`scale` takes only numbers, not null"],
    [shown({ pickable: 0 }), "models[0]", "`pickable` takes a boolean, not 0"],
    [shown({ pickable: "false" }), "models[0]", '`pickable` takes a boolean, not "false"'],
    [shown({ cast_shadows: 1 }), "models[0]", "`cast_shadows` takes"],
    [shown({ cast_shadows: null }), "models[0]", "`cast_shadows` takes"],
    [{ camera, background: "#000" }, "the background", '`color` takes a list, not "#000"'],
    [{ camera, background: [0, 0, null] }, "the background", "`color` takes only numbers, not null"],
    [{ camera, shader: "@fragment" }, "the shader", 'a shader is an object, not "@fragment"'],
    [{ camera, shader: { source: null } }, "the shader", "`source` takes a string, not null"],
    [shaded(null), "the shader", "`params` takes a list, not null"],
    [shaded([1, 1, 1, 1]), "the shader", "`params` takes lists of 4 numbers, not 1"],
    [shaded(hole([1, 1, 1, 1])), "the shader", "`params` takes lists of 4 numbers, not undefined"],
    [shaded([[1, 1, 1, null]]), "the shader", "`params` takes only numbers, not null"],
  ]);
  // What there is none of is missing, and a kind that is none is said as it was given.
  assert.deepEqual([refusal(() => encodeScene({} as Scene)).code, refusal(() => encodeScene(lit({ kind: undefined }) as unknown as Scene)).code], ["missing_camera", "missing_field"]);
  refused("unknown_light", [[lit({ kind: "Point" }), "lights[0]", '"Point" is no kind of light'], [lit({ kind: 3 }), "lights[0]", "3 is no kind of light"]]);
});

test("a model's address is a path on its page's origin", () => {
  for (const good of ["/", "/models/a.glb", "/a%20b?c=d#e", "/\u{e9}t\u{e9}.glb", "/" + "a".repeat(8191)]) assert.ok(isOriginPath(good), good.slice(0, 40));
  const bad = ["", "a.glb", "https://a.test/b", "//a.test/b", "/a\\b", "/a b", "/a\tb", "/a\nb", "/a\u007fb", "/a\u0085b", "/a\u00a0b", "/a\u2028b", "/a\u3000b", "/" + "a".repeat(8192), "/" + "\u{e9}".repeat(4096)];
  for (const text of bad) assert.ok(!isOriginPath(text), JSON.stringify(text.slice(0, 40)));
});

test("the version a client asks for a scene in", () => {
  const cases: [string | undefined, number | undefined][] = [
    [undefined, undefined],
    ["text/html, */*", undefined],
    ["application/x-rweb-frame", undefined],
    ["application/x-rweb-frame;level=6;scene=1", 1],
    ["application/x-rweb-frame; Scene=2", 2],
    ["application/x-rweb-frame;scene=0", 0],
    ["application/x-rweb-frame;scene=yes", undefined],
    ["application/x-rweb-frame;scene=1;scene=", undefined],
    ["text/html;scene=1, application/x-rweb-frame", undefined],
  ];
  for (const [accept, version] of cases) assert.equal(askedScene(accept), version, accept);
});

// ---- a page that shows one ----------------------------------------------------------------

const room: Scene = { camera, lights: [{ kind: "ambient", intensity: 1 }], models: [chair], background: [0, 0, 0] };
const words = (route: string): Desc => article({ title: "A room" }, paragraph({}, text(`A chair in a black room, ${route}.`)));

const said: string[] = [];
const describe = (): Desc => words("in words");
const PAGES = [
  scenePage({ route: "/room/{n}", scene: async (ctx) => ({ ...room, models: [{ ...chair, id: ctx.param("n") }] }), describe: async (ctx) => words(ctx.param("n")) }),
  scenePage({ route: "/bare", scene: () => ({ camera }), describe }),
  // Each asks for what the page is not asked for here.
  scenePage({ route: "/only-scene", scene: () => room, describe: () => { throw new Error("nobody asked for words"); } }),
  scenePage({ route: "/only-words", scene: () => { throw new Error("nobody asked for a scene"); }, describe }),
  scenePage({ route: "/gone", scene: () => { throw new LoadError(410, "it was sold"); }, describe: () => { throw new LoadError(410, "it was sold"); } }),
  scenePage({ route: "/private", scene: (ctx) => { if (ctx.request.cookie("session") === undefined) throw new Refusal("sign in first"); return room; }, describe }),
  scenePage({ route: "/broken", scene: () => ({ camera: { fov_y: 200 } }), describe: () => box({}, text("Not an article")) }),
];
const site = new Site([...PAGES, contentPage({ route: "/bare-words", content: describe })], { zstd: "raw", log: (m) => said.push(m) });

function ask(path: string, headers: Record<string, string>, method = "GET", of = site): Promise<Answer> {
  return of.answer({ method, path, headers: new Map(Object.entries(headers).map(([k, v]) => [k, [v]])) });
}

const header = (a: Answer, name: string) => a.headers.find(([k]) => k === name)?.[1];
const utf8 = (b: Uint8Array) => new TextDecoder().decode(b);

const SCENE = "application/x-rweb-frame;level=6;scene=1";
const FRAME_ONLY = { "x-rweb-mode": "frame" };

test("a client that reads the written form gets the scene, all there is of the page", async () => {
  const want = encodeScene({ ...room, models: [{ ...chair, id: "7" }] });
  for (const [mode, flags] of [[{}, FLAGS.PAGE_DATA], [FRAME_ONLY, FLAGS.FRAME_ONLY], [{ ...FRAME_ONLY, "x-rweb-purpose": "ahead" }, FLAGS.FRAME_ONLY]] as const) {
    for (const [accept, kind] of [[SCENE, KIND.SCENE_DESC_ZSTD], ["application/x-rweb-frame;scene=9", KIND.SCENE_DESC_ZSTD], [`${SCENE};frames=plain`, KIND.SCENE_DESC]] as const) {
      const a = await ask("/room/7", { accept, ...mode });
      assert.equal(a.status, 200);
      const s = decodeStream(a.body);
      assert.equal(s.flags, flags);
      assert.deepEqual(s.frames.map((f) => f.kind), [KIND.ROUTE_HEADER, kind]);
      assert.equal(toHex(s.frames[1]!.payload), toHex(want));
      assert.equal(header(a, "cache-control"), undefined);
      const head = await ask("/room/7", { accept, ...mode }, "HEAD");
      assert.deepEqual([head.status, head.headers, head.body.length], [200, a.headers, 0]);
    }
  }
});

test("the plain frame of a scene takes the answer's coding", async () => {
  const of = new Site(PAGES, { log: () => {} });
  const plain = await ask("/bare", { accept: `${SCENE};frames=plain` }, "GET", of);
  assert.equal(header(plain, "content-encoding"), undefined);
  const coded = await ask("/bare", { accept: `${SCENE};frames=plain`, "accept-encoding": "gzip" }, "GET", of);
  assert.equal(header(coded, "content-encoding"), "gzip");
  assert.equal(header(coded, "vary"), header(plain, "vary"));
  const { gunzipSync } = await import("node:zlib");
  assert.equal(toHex(new Uint8Array(gunzipSync(coded.body))), toHex(plain.body));
});

test("a client that names no version of it gets the page in words, as a page that is read", async () => {
  const forms = ["application/x-rweb-frame;level=6", "application/x-rweb-frame;level=6;scene=0", "application/x-rweb-frame;level=6;frames=plain", "application/x-rweb-frame;level=5", "application/x-rweb-frame", "text/html", "text/markdown", "*/*"];
  for (const accept of forms) {
    for (const mode of [{}, FRAME_ONLY]) {
      const [scene, read] = [await ask("/bare", { accept, ...mode }), await ask("/bare-words", { accept, ...mode })];
      assert.equal(scene.status, 200);
      assert.deepEqual(scene.headers, read.headers, accept);
      if (accept.startsWith("application/x-rweb-frame")) {
        const [a, b] = [decodeStream(scene.body), decodeStream(read.body)];
        assert.equal(a.flags, b.flags, accept);
        assert.deepEqual(a.frames.slice(1), b.frames.slice(1), accept);
        assert.ok(a.frames.length > 1);
      } else assert.equal(utf8(scene.body).replaceAll("/bare", "/bare-words"), utf8(read.body), accept);
    }
  }
  const md = utf8((await ask("/bare", { accept: "text/markdown" })).body);
  assert.match(md, /A chair in a black room, in words\./);
});

test("its HTML is its words, without the scene and without a script", async () => {
  const shell = ShellAssets.fromFiles([["boot.js", new Uint8Array([1])]]);
  const of = new Site(PAGES, { shell, log: () => {} });
  const html = utf8((await ask("/room/7", { accept: "text/html" }, "GET", of)).body);
  assert.match(html, /<title>A room<\/title>/);
  assert.match(html, /<p[^>]*>A chair in a black room, 7\.<\/p>/);
  assert.doesNotMatch(html, /<script|chair\.glb|<canvas/);
});

test("only what a request asks for is made", async () => {
  said.length = 0;
  assert.deepEqual(decodeStream((await ask("/only-scene", { accept: SCENE })).body).frames.map((f) => f.kind), [KIND.ROUTE_HEADER, KIND.SCENE_DESC_ZSTD]);
  for (const accept of ["text/html", "text/markdown", "application/x-rweb-frame;level=6"]) {
    const a = await ask("/only-words", { accept });
    assert.equal(a.status, 200, accept);
  }
  // `HEAD` asks for no frames: neither function runs.
  assert.equal((await ask("/only-words", { accept: SCENE }, "HEAD")).status, 200);
  assert.equal((await ask("/only-scene", { accept: "application/x-rweb-frame;level=6" }, "HEAD")).status, 200);
  assert.deepEqual(said, []);
});

test("why there is no scene is the answer, in each form", async () => {
  const cases = [
    ["/gone", 410, "it was sold"],
    ["/private", 403, "sign in first"],
    ["/broken", 500, "the page failed on its server"],
  ] as const;
  for (const [path, status, message] of cases) {
    for (const [mode, flags] of [[{}, FLAGS.PAGE_DATA], [FRAME_ONLY, FLAGS.FRAME_ONLY]] as const) {
      said.length = 0;
      const a = await ask(path, { accept: SCENE, ...mode });
      assert.equal(a.status, 200);
      const s = decodeStream(a.body);
      assert.equal(s.flags, flags);
      assert.deepEqual(s.frames.map((f) => f.kind), [KIND.ROUTE_HEADER, KIND.SERVER_ERROR]);
      const payload = s.frames[1]!.payload;
      assert.deepEqual([payload[0]! | (payload[1]! << 8), utf8(payload.subarray(2))], [status, message]);
      // What is wrong with the scene is for whoever wrote it.
      assert.equal(said.length, status === 500 ? 1 : 0);
      if (status === 500) assert.match(said[0]!, /cannot load \/broken .* its scene failed: .*out_of_range: the camera: `fov_y`/);
    }
    if (path === "/private") continue;
    assert.equal((await ask(path, { accept: "text/html" })).status, status);
    assert.equal((await ask(path, { accept: "text/markdown" })).status, status);
  }
  const cookie = await ask("/private", { accept: SCENE, cookie: "session=1" });
  assert.equal(decodeStream(cookie.body).frames[1]!.kind, KIND.SCENE_DESC_ZSTD);
});

test("a page with a scene says both what it shows and what that is in words", () => {
  const without = (page: object) => () => new Site([page as ScenePage]);
  assert.throws(without({ route: "/a", scene: () => room }), (e: unknown) => e instanceof SiteError && /`describe`/.test(e.message));
  assert.throws(without({ route: "/a", scene: room, describe }), (e: unknown) => e instanceof SiteError);
});

test("a page is what its functions make it, whatever else it holds", async () => {
  const kinds = async (page: object) => {
    const log: string[] = [];
    const of = new Site([{ route: "/a", ...page } as ScenePage], { zstd: "raw", log: (m) => log.push(m) });
    const html = await ask("/a", { accept: "text/html" }, "GET", of);
    assert.match(utf8(html.body), /A chair in a black room/);
    const frames = [];
    for (const accept of [SCENE, "application/x-rweb-frame;level=6"]) frames.push(decodeStream((await ask("/a", { accept }, "GET", of)).body).frames.map((f) => f.kind));
    assert.deepEqual([html.status, log], [200, []]);
    return frames;
  };
  const { ROUTE_HEADER, SCENE_DESC_ZSTD, CONTENT_ZSTD, CONTENT_END, FIRST_FRAME_ZSTD, SERVER_PAGE } = KIND;
  const scene = [[ROUTE_HEADER, SCENE_DESC_ZSTD], [ROUTE_HEADER, CONTENT_ZSTD, CONTENT_END]];
  const read = [scene[1], scene[1]];
  const drawn = [[ROUTE_HEADER, FIRST_FRAME_ZSTD], [ROUTE_HEADER, FIRST_FRAME_ZSTD]];
  const live = [[ROUTE_HEADER, FIRST_FRAME_ZSTD, SERVER_PAGE], [ROUTE_HEADER, FIRST_FRAME_ZSTD, SERVER_PAGE]];
  const render = () => box({}, text("A chair in a black room"));
  // What is `undefined` is not there.
  assert.deepEqual(await kinds({ scene: () => room, describe, content: undefined }), scene);
  assert.deepEqual(await kinds({ content: describe, scene: undefined }), read);
  // Nor is a `scene` that shows none: a page that is read may have a member of that name.
  assert.deepEqual(await kinds({ content: describe, scene: "kitchen" }), read);
  assert.deepEqual(await kinds({ render, start: undefined, content: undefined, scene: undefined }), drawn);
  // A page that draws its view may have a `scene`, a `content` or a `describe` of its own.
  const own = [{ scene: "kitchen" }, { content: "kitchen" }, { scene: () => "kitchen", describe: () => "a kitchen" }, { content: () => "kitchen" }];
  for (const members of own) {
    assert.deepEqual(await kinds({ render, ...members }), drawn);
    assert.deepEqual(await kinds(Object.assign(livePage({ route: "/a", start: () => 0, render }), members)), live);
  }
  // A page of two kinds is the same one in every form.
  assert.deepEqual(await kinds({ scene: () => room, describe, content: () => { throw new Error("nobody asked for this"); } }), scene);
  // One with a state and nothing that draws it is none.
  assert.throws(() => new Site([{ route: "/a", start: () => 0, scene: () => room, describe } as unknown as ScenePage]), (e: unknown) => e instanceof SiteError);
});
