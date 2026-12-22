// The example's one page. It has no logic: what it shows is its first frame, and nothing on
// it answers input, so it says so.

import { box, px, text, type Page } from "../../../sdk/typescript/dist/src/index.js";

/** `/hello/{name}`: a greeting for the name in the path. */
export const hello: Page = {
  route: "/hello/{name}",
  render: (page) =>
    box(
      { key: "hello", flow: "column", padding_top: px(16), padding_right: px(16), padding_bottom: px(16), padding_left: px(16), gap: px(8) },
      // The route value as the path has it, as a page running in a client gets it.
      box({ text_size: px(20), bold: true }, text(`Hello, ${page.raw("name")}`)),
      box({}, text("This page is served by Node. Nothing on it responds to input.")),
    ),
};

/** Every page of the site. */
export const pages: Page[] = [hello];
