// The example's pages. The one here has no logic: what it shows is its first frame, and nothing
// on it answers input, so it says so. Two are read, one is a 3D scene, and the others run on this
// server while someone has them open.

import { box, px, text, type AnyLivePage, type ContentPage, type Page, type ScenePage } from "../../../sdk/typescript/dist/src/index.js";
import { basket } from "./basket.js";
import { guide, handbook } from "./guide.js";
import { note } from "./note.js";
import { parcel } from "./parcel.js";
import { showroom } from "./showroom.js";

/** `/hello/{name}`: a greeting for the name in the path. */
export const hello: Page = {
  route: "/hello/{name}",
  render: (page) =>
    box(
      { key: "hello", flow: "column", padding_top: px(16), padding_right: px(16), padding_bottom: px(16), padding_left: px(16), gap: px(8) },
      // The route value as the path has it, as a page running in a client gets it.
      box({ text_size: px(20), bold: true }, text(`Hello, ${page.raw("name")}`)),
      box({}, text("Nothing on this page responds to input.")),
    ),
};

/** Every page of the site. */
export const pages: (Page | AnyLivePage | ContentPage | ScenePage)[] = [hello, basket, note, parcel, guide, handbook, showroom];
