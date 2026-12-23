// Pages that are read: a text of blocks, which the server sends as an `article`. A browser of
// this vocabulary lays them out itself, an ordinary browser gets the elements HTML has for them,
// and an agent gets Markdown. Nothing of them runs anywhere but here.

import {
  article, code, code_block, contentPage, emphasis, heading, item, item_list, link, LoadError, paragraph, quote, rule, strong, struck, table, table_cell, table_row, text,
  type ContentPage, type Desc,
} from "../../../sdk/typescript/dist/src/index.js";

/** A cell with one line of text. */
function cell(words: string, text_align?: "center" | "right"): Desc {
  return table_cell({ text_align }, paragraph({}, text(words)));
}

/** `/guide`: a short text with every block an article has but a picture. */
export const guide: ContentPage = contentPage({
  route: "/guide",
  content: () =>
    article(
      { title: "How we pack an order" },
      heading({ heading_level: 1 }, text("How we pack an order")),
      paragraph(
        {},
        text("Every parcel leaves with a "),
        strong("packing slip"),
        text(", a label and enough padding. What you put in "),
        link("your basket", { href: "/basket" }),
        text(" is what we pack, "),
        emphasis("in that order"),
        text("."),
      ),
      heading({ heading_level: 2 }, text("Before you start")),
      item_list(
        {},
        item({}, paragraph({}, text("Check the address against the order."))),
        item(
          {},
          paragraph({}, text("Pick a box:")),
          item_list(
            { list_start: 1 },
            item({}, paragraph({}, text("measure the largest item,"))),
            item({}, paragraph({}, text("add a hand's width on each side."))),
          ),
        ),
        item({}, paragraph({}, struck("Print two labels."), text(" One label is enough."))),
      ),
      quote({}, paragraph({}, text("If it rattles, it is not packed.")), paragraph({}, emphasis("The night shift"))),
      heading({ heading_level: 2 }, text("Boxes")),
      table(
        {},
        table_row({ header_row: true }, cell("Box"), cell("Holds", "right"), cell("Shelf", "center")),
        table_row({}, cell("Small"), cell("2 kg", "right"), cell("A", "center")),
        table_row({}, cell("Large"), cell("15 kg", "right"), cell("C", "center")),
        // A shorter row ends with empty cells.
        table_row({}, cell("Pallet")),
      ),
      heading({ heading_level: 2 }, text("The label")),
      paragraph({}, text("A label is one line of "), code("key=value"), text(" pairs. "), link("The order's own page", { href: "/note", bold: true }), text(" has a copy.")),
      code_block("to=Ada Lovelace\nbox=small\n  fragile=yes\n", { language: "ini" }),
      rule(),
      paragraph({ as_written: true }, text("The warehouse\nOpen from 6 to 22")),
    ),
});

/** The most chapters `/handbook/{chapters}` writes: far from what a page may hold. */
const MOST = 2000;

/** `/handbook/{chapters}`: a text as long as its address says. Its first screen is sent before the rest is written. */
export const handbook: ContentPage = contentPage({
  route: "/handbook/{chapters}",
  content: (page) => {
    const chapters = /^[1-9][0-9]{0,3}$/.test(page.param("chapters")) ? Number(page.param("chapters")) : 0;
    if (chapters === 0 || chapters > MOST) throw new LoadError(404, `a handbook has 1 to ${MOST} chapters`);
    const blocks: Desc[] = [heading({ heading_level: 1 }, text("The handbook"))];
    for (let n = 1; n <= chapters; n++) {
      blocks.push(
        heading({ heading_level: 2 }, text(`Chapter ${n}`)),
        paragraph({}, text(`Parcel ${n} waits on shelf ${(n * 7) % 90}. Whoever takes it checks the slip, the label and the seal, and signs line ${n} of the book.`)),
        paragraph({}, text(`What is left over goes back to bin ${(n * 13) % 40}, and the bin is counted before the shift ends.`)),
      );
    }
    blocks.push(paragraph({}, text("The end of the handbook.")));
    return article({ title: "The handbook" }, ...blocks);
  },
});
