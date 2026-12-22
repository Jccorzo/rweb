# rweb server SDK for TypeScript

Serve rweb pages from Node. The package is a second implementation of the view format's
producer side ([`docs/VIEW.md`](../../docs/VIEW.md)) and of a page's answers
([`docs/PROTOCOL.md`](../../docs/PROTOCOL.md)). The Rust crates are the reference, and the same
tree gives the same bytes. It is private (not published) and has no runtime dependencies. It
needs Node 20 or later.

```ts
import { box, px, serve, Site, text, type Page } from "rweb-sdk";

const hello: Page = {
  route: "/hello/{name}",
  render: (page) =>
    box({ key: "hello", flow: "column", gap: px(8) },
      box({ bold: true }, text(`Hello, ${page.raw("name")}`))),
};

await serve(new Site([hello]), 8080);
```

[`examples/node-pages`](../../examples/node-pages) is that page as a runnable example.

## What it offers

- **Building a tree.** One function per element of the vocabulary (`box`, `text`, `form`,
  `button`, `text_input`, `select`, ...; `switch_`, whose name JavaScript keeps) takes the
  vocabulary's properties by name; `px`, `color` and `rgba` make lengths and colors. A description is checked before anything is
  written, and an error names the node by its path (`/1/0`) and its key. The rules on forms
  (names unique in a form, options only in lists, and so on) are among the checks.
- **Encoding.** `snapshot(desc)` is the canonical first frame. A `Producer` keeps the tree a
  reader holds: `render(desc)` gives a snapshot the first time and a patch after that, the
  same patch the Rust producer writes, which a Rust reader applies.
- **Reading.** `Tree` applies snapshots and patches whole or not at all, with the reader's
  errors and byte offsets. `dump`, `parseOps` and `formatOp` are the text forms.
- **HTML.** `treeHtml(tree)` is the tree's HTML (section 13 of the view format). `pageHtml`
  and `documentMarkdown` are a page's whole HTML and Markdown, as the Rust server writes them.
- **Frame streams.** `FrameWriter`, `pageStream` and `errorStream` write streams at protocol
  major 2. The first frame is a zstd frame, from Node's own zstd where it has one
  (`zlib.zstdCompressSync`) and raw blocks otherwise; both are standard zstd frames.
  The writer refuses what a reader would refuse: frames over 16 MiB, a target over 4096
  bytes, unknown capabilities, frames out of order.
- **A site.** `Site` answers a page request as the Rust server does, without the frames about
  a guest module. It does the same negotiation of HTML, Markdown and frame streams, returns the
  same `Vary`, `Allow` and content types, the same failures (`400`, `404`, `405`, `406`,
  `503` for a declined fetch ahead) and the same messages. Route parameters are
  percent-decoded strictly, up to 16 KiB, with typed errors. `serve` and `listener` put it on
  Node's `http` module.

Not here yet: events, the page token, a server-driven exchange, request bodies. An ordinary
browser shows such a page as HTML that does not respond to input: a form shows, and what is
typed in it goes nowhere. A producer here has seen no edit, so what it writes to a control's
value carries no edit count (section 14 of the view format). The rweb browser shows its
first frame, marked not interactive, and says that it does not respond to input: nothing runs
the page, since it comes without a guest module and without the frame of a server that drives it
(`docs/PROTOCOL.md`, sections 4.10 and 11).

## Generated tables

`src/vocab.ts` and `src/elements.ts` are generated from
[`crates/rweb-view/vocabulary.json`](../../crates/rweb-view/vocabulary.json), and no tag is
typed by hand. After a change to the vocabulary:

```sh
npm run generate          # writes the tables
npm run check-generated   # fails when they are stale (a test checks this too)
```

What the tables cannot say is written by hand, and the compiler names what is missing:

- **A new element** needs its HTML. The build fails in `src/html.ts` with the element's name
  until `shape()` has a case for it, written from section 13 of the view format. A control also
  needs its place in `controlOf()` (`src/tree.ts`), which says what the user changes in it.
- **A new event** needs its reader. The build fails in `src/events.ts` with the event's name
  until `READERS` has it. What it does to a page is a case in `src/live.ts`.
- **A new property** needs nothing more, unless it changes the HTML: then `src/html.ts` changes
  too, and only the comparison with the Rust side notices when it does not.
- **A new type of value**, or a new rule on where nodes may be, is code in `src/values.ts`,
  `src/text.ts` and `src/tree.ts`.

## Checks

```sh
npm ci --ignore-scripts   # typescript and @types/node, pinned, nothing else
npm run check-generated
npm test                  # builds the package and the example, then runs Node's test runner
```

The tests read the shared conformance vectors (`crates/rweb-view/vectors/`). Two Rust tests
compare the package with the Rust side. They are ignored by default and run after `npm test`:

```sh
cargo test -p rweb-view --test typescript -- --ignored      # producer, patches, HTML
cargo test -p rweb-browser --test node_pages -- --ignored   # the example in the client runtime
```

`RWEB_NODE` names the `node` they run.
