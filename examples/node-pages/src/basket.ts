// A page whose logic runs on this server: a count, a list that clicks change, a form the page
// checks, and an action not everybody may take. Its state is plain data; every handler takes it
// and gives the next one, and `render` draws whatever it is given.

import { box, button, checkbox, disclosure, form, heading, link, list, list_rest, livePage, paragraph, px, Refusal, row, strong, text, text_input } from "../../../sdk/typescript/dist/src/index.js";

interface Item {
  readonly id: number;
  readonly name: string;
}

interface Basket {
  readonly count: number;
  readonly items: readonly Item[];
  /** The id the next item gets. */
  readonly next: number;
  /** What was wrong with the last submit. */
  readonly problem: string | undefined;
  /** Whether the user has opened how it comes: until then it is marked new. */
  readonly read: boolean;
  /** The things bought before that the browser needs now: from which to which, counted from 0. */
  readonly before: { readonly first: number; readonly last: number };
  /** How often it asked for them. */
  readonly asked: number;
}

/** How many things were bought before. */
const BEFORE = 2000;

const start: Basket = {
  count: 0,
  items: [
    { id: 1, name: "Apples" },
    { id: 2, name: "Bread" },
  ],
  next: 3,
  problem: undefined,
  read: false,
  before: { first: 0, last: 1 },
  asked: 0,
};

/** What makes a node one to click, with the role that says so. */
const clicked = { clickable: true, role: "button" } as const;

/** One item. Its key names it, so it keeps its place in the browser when others go. */
function shown(item: Item) {
  return box(
    { key: `item-${item.id}`, flow: "row", align: "center", gap: px(8) },
    box({}, text(item.name)),
    button({ key: "remove", ...clicked, label: `Remove ${item.name}` }, text("Remove")),
  );
}

export const basket = livePage<Basket>({
  route: "/basket",
  start: () => start,
  render: ({ count, items, problem, read, before, asked }) =>
    box(
      { key: "basket", flow: "column", padding_top: px(16), padding_right: px(16), padding_bottom: px(16), padding_left: px(16), gap: px(8) },
      box({ key: "count" }, text(`Clicked ${count} times`)),
      button({ key: "add-one", ...clicked }, text("Click")),
      box({ key: "items", flow: "column", gap: px(4) }, ...items.map(shown)),
      form(
        { key: "new-item", flow: "column", gap: px(8) },
        text_input("", { key: "name", name: "name", label: "Item", placeholder: "What to buy", max_length: 40 }),
        ...(problem === undefined ? [] : [box({ key: "problem" }, text(problem))]),
        button({ key: "add-item", submits: true }, text("Add")),
      ),
      button({ key: "empty", ...clicked, ...(items.length === 0 ? { disabled: true } : {}) }, text("Empty the basket")),
      heading({ key: "beside", heading_level: 2 }, text("Beside the basket")),
      // The browser follows the link: no handler, and nothing is sent here.
      paragraph(
        { key: "about" },
        text("It holds "),
        strong(String(items.length)),
        text(" things. Keep "),
        link("a note", { key: "to-note", href: "/note" }),
        text(" of what else to buy."),
      ),
      // The browser shows and hides it by itself. The page asks to be told of the first time only.
      disclosure({ key: "how", toggles: "delivery", checked: read, ...(read ? {} : { report: "edit" }) }, text(read ? "How it comes" : "New: how it comes")),
      paragraph({ key: "delivery" }, text("By road, to the door.")),
      // As long as it is, the page holds only the rows near what the user sees.
      list(
        { key: "before", total_rows: BEFORE, row_height: 24 },
        ...Array.from({ length: before.last - before.first + 1 }, (_, i) => before.first + i).map((i) =>
          row({ key: `before-${i}`, row_index: i }, text(`Bought before: ${i + 1}`)),
        ),
        list_rest({}, text(`${BEFORE} in all`)),
      ),
      // No handler hears of these two: what the user does with them stays in the browser, and
      // nothing the page draws later takes it back.
      checkbox({ key: "wrap", flow: "row", align: "center", checked: false }, text("Gift wrap")),
      text_input("", { key: "wish", label: "A wish", report: "edit" }),
      box({ key: "asked" }, text(`Asked for rows ${asked} times`)),
    ),
  on: {
    click: {
      "add-one": (s) => ({ ...s, count: s.count + 1 }),
      // A form is not clicked (its button and Enter submit it): this never runs.
      "new-item": (s) => ({ ...s, count: s.count + 1 }),
      // Which row: the key of the row the button is in.
      remove: (s, e) => ({ ...s, items: s.items.filter((item) => !e.keys.includes(`item-${item.id}`)) }),
      // Checked for the request that carries this click. Who loaded the page does not count.
      empty: (s, _, ctx) => {
        if (ctx.request.cookie("session") === undefined) throw new Refusal("Sign in to empty the basket.");
        return { ...s, items: [] };
      },
    },
    change: {
      how: (s) => ({ ...s, read: true }),
    },
    viewport: {
      before: (s, { first, last }) => ({ ...s, before: { first, last }, asked: s.asked + 1 }),
    },
    submit: {
      "new-item": (s, e) => {
        const name = e.text("name").trim();
        if (name === "") return { ...s, problem: "An item needs a name." };
        if (s.items.some((item) => item.name === name)) return { ...s, problem: `${name} is in the basket already.` };
        // The input is drawn empty again: the next render writes that over what was submitted.
        return { ...s, items: [...s.items, { id: s.next, name }], next: s.next + 1, problem: undefined };
      },
    },
  },
});
