// A page that keeps a note in the browser's own store for this origin: the server holds it only
// while the page is open. It also sends the browser to another page.

import { box, button, livePage, px, text, text_input } from "../../../sdk/typescript/dist/src/index.js";

interface Note {
  readonly text: string;
  readonly said: string;
}

export const note = livePage<Note>({
  route: "/note",
  capabilities: ["OriginKvStore", "Navigator"],
  start: () => ({ text: "", said: "Looking for your note…" }),
  // Runs once the browser has the page: only then can it be asked for something.
  opened: async (_, { store }) => {
    const kept = await store.get("note");
    return { text: kept ?? "", said: kept === undefined ? "Nothing kept yet." : "Your note, as you left it." };
  },
  render: (s) =>
    box(
      { key: "note-page", flow: "column", gap: px(8) },
      text_input(s.text, { key: "note", name: "note", label: "Note", report: "done", max_length: 200 }),
      box({ key: "said" }, text(s.said)),
      box({ flow: "row", gap: px(8) }, button({ key: "forget", clickable: true }, text("Forget it")), button({ key: "to-basket", clickable: true }, text("To the basket"))),
    ),
  on: {
    value: {
      note: async (s, e, { show, store }) => {
        show({ text: e.value, said: "Keeping…" });
        await store.set("note", e.value);
        return { text: e.value, said: "Kept in this browser." };
      },
    },
    click: {
      forget: async (_, __, { store }) => {
        await store.remove("note");
        return { text: "", said: "Nothing kept." };
      },
      "to-basket": async (s, _, { navigate }) => {
        await navigate("/basket");
        return s;
      },
    },
  },
});
