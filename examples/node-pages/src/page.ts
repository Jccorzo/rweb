// The example's pages. The one here has no logic: what it shows is its first frame, and nothing
// on it answers input, so it says so. The others run on this server while someone has them open.

import { box, px, text, type AnyLivePage, type Page } from "../../../sdk/typescript/dist/src/index.js";
import { basket } from "./basket.js";
import { note } from "./note.js";
import { parcel } from "./parcel.js";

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
export const pages: (Page | AnyLivePage)[] = [hello, basket, note, parcel];
