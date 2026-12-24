// A 3D page: the parcels of the day on a floor, under a shader sky. The page describes its scene
// and the browser draws it, with models from this server's `/models/` paths (`models.ts`). It
// also says the same in words, for whoever gets no scene: an ordinary browser, an agent, a browser
// that does not read this form of a scene. Nothing of it runs in any of them.

import { article, heading, item, item_list, link, paragraph, scenePage, text, type Desc, type Scene, type ScenePage } from "../../../sdk/typescript/dist/src/index.js";

/** The sky: a vertical gradient between two colors the page sets, with a slow shimmer. */
const SKY = `@fragment
fn main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let shimmer = 0.02 * sin(rweb.time * 0.5 + uv.x * 6.0);
    let t = clamp(uv.y + shimmer, 0.0, 1.0);
    return mix(rweb.params[0], rweb.params[1], t);
}
`;

/** The parcels of the day, from left to right: how long an edge of each is, in meters. */
const PARCELS = [0.6, 0.7, 0.8, 0.9, 1];

/** The parcels in a row on the floor. A click on one is reported with its `id`. */
const scene = (): Scene => ({
  camera: { fov_y: 45, eye: [0, 3, 8], target: [0, 0.5, 0], orbit: { min: 3, max: 20, auto_rotate: 8 } },
  lights: [
    { kind: "ambient", intensity: 0.3 },
    { kind: "directional", direction: [-0.4, -1, -0.6], color: [1, 0.95, 0.9], intensity: 3 },
  ],
  models: [
    { id: "floor", src: "/models/floor.glb" },
    ...PARCELS.map((scale, i) => ({ id: `parcel-${i + 1}`, src: "/models/parcel.glb", translation: [1.6 * (i - 2), 0.5, 0], scale, pickable: true }) as const),
  ],
  shader: { source: SKY, params: [[0.55, 0.65, 0.8, 1], [0.05, 0.1, 0.25, 1]] },
});

/** The same in words. */
const describe = (): Desc =>
  article(
    { title: "The showroom" },
    heading({ heading_level: 1 }, text("The showroom")),
    paragraph({}, text("The parcels of the day, side by side on a grey floor under a blue sky:")),
    item_list({ list_start: 1 }, ...PARCELS.map((edge) => item({}, paragraph({}, text(`a cardboard box with a strip of tape, ${edge * 100} cm on each side`))))),
    paragraph({}, link("How we pack an order", { href: "/guide" })),
  );

/** `/showroom`: the parcels of the day in 3D. */
export const showroom: ScenePage = scenePage({ route: "/showroom", scene, describe });
